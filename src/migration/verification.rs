use std::collections::{BTreeMap, BTreeSet};

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounting::money::MONEY_SCALE;
use crate::accounting::period_close::PeriodCloseService;
use crate::migration::bank_staging::{
    BankObjectRow, FinancialAccountCandidate, IngestionEnvelopeTargetEvidence, IngestionItemTargetEvidence,
    envelope_target_hash_evidence, item_target_hash_evidence, materialize_row, resolve_financial_account_id_from_keys,
};
use crate::migration::dependency_input_sha256;
use crate::migration::journal_history::{
    self, BatchRow as JournalBatchRow, JournalHeaderSnapshot, JournalLineTargetEvidence, PlannedState,
    ReferenceResolver, ReferenceResolverSeed, SourceLine, decimal_key, exact_scale8_decimal, grouping_key,
    journal_header_target_hash, journal_line_target_hash_evidence, payload_text, payload_text_values, source_order,
};
use crate::migration::mapping_review::{canonical_mapping_text, load_reference_target_snapshot_for_read};

const VERIFIER_VERSION: &str = "migration-verification-v1";
const RULE_VERSION: &str = "quickbooks-control-totals-v1";
const SCHEMA_VERSION: &str = "migration-verification-schema-v1";
const PRE_OPERATION_KEY: &str = "validate-pre-commit";
const POST_OPERATION_KEY: &str = "verify-post-commit";
const FINAL_OPERATION_KEY: &str = "verify-final-cutover";
const PRE_ORDERING_INDEX: i32 = 5;
const POST_ORDERING_INDEX: i32 = 40;
const FINAL_ORDERING_INDEX: i32 = 50;
const ZERO_TOLERANCE_POLICY: &str = "zero_exact_scale8";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct VerificationRunResult {
    pub batch_id: Uuid,
    pub operation_id: Uuid,
    pub verification_report_id: Uuid,
    pub input_snapshot_id: Uuid,
    pub verification_type: String,
    pub overall_result: String,
    pub batch_status: String,
    pub critical_count: i32,
    pub blocking_count: i32,
    pub control_total_count: i64,
    pub exception_count: i64,
    pub report_sha256: String,
    pub input_snapshot_sha256: String,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct VerificationAcceptanceInput {
    pub workspace_id: Uuid,
    pub verification_report_id: Uuid,
    pub actor_user_id: i64,
    pub reason: String,
    pub corrective_fallback_expectation: Option<String>,
    pub acceptance_scope: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct VerificationAcceptanceResult {
    pub acceptance_id: Uuid,
    pub verification_report_id: Uuid,
    pub batch_id: Uuid,
    pub batch_status: String,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerificationKind {
    PreCommit,
    PostCommit,
    FinalCutover,
}

impl VerificationKind {
    fn report_type(self) -> &'static str {
        match self {
            Self::PreCommit => "pre_commit_validation",
            Self::PostCommit => "post_commit_verification",
            Self::FinalCutover => "final_cutover_verification",
        }
    }

    fn operation_type(self) -> &'static str {
        match self {
            Self::PreCommit => "validate_pre_commit",
            Self::PostCommit => "verify_post_commit",
            Self::FinalCutover => "verify_final_cutover",
        }
    }

    fn operation_key(self) -> &'static str {
        match self {
            Self::PreCommit => PRE_OPERATION_KEY,
            Self::PostCommit => POST_OPERATION_KEY,
            Self::FinalCutover => FINAL_OPERATION_KEY,
        }
    }

    fn ordering_index(self) -> i32 {
        match self {
            Self::PreCommit => PRE_ORDERING_INDEX,
            Self::PostCommit => POST_ORDERING_INDEX,
            Self::FinalCutover => FINAL_ORDERING_INDEX,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RemediationVerificationProvenance {
    corrective_batch_id: Uuid,
    remediates_report_id: Uuid,
}

pub struct MigrationVerificationService;

impl MigrationVerificationService {
    /// Must run inside `with_workspace_context`: verification evidence, reports, and lifecycle
    /// transitions are one serialized tenant transaction.
    pub async fn validate_pre_commit(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<VerificationRunResult> {
        run(workspace_id, batch_id, actor_user_id, VerificationKind::PreCommit).await
    }

    /// Must run inside `with_workspace_context`.
    pub async fn verify_post_commit(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<VerificationRunResult> {
        run(workspace_id, batch_id, actor_user_id, VerificationKind::PostCommit).await
    }

    /// Must run inside `with_workspace_context`. This is the root-chain re-verification path
    /// after a verified corrective child; it records immutable remediation provenance instead
    /// of overwriting or hiding the original failed report.
    pub async fn verify_remediated_post_commit(
        workspace_id: Uuid,
        batch_id: Uuid,
        corrective_batch_id: Uuid,
        remediates_report_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<VerificationRunResult> {
        validate_actor(workspace_id, actor_user_id, VerificationKind::PostCommit).await?;
        let lock_key = format!("migration-verification:{}:{workspace_id}", "verify_post_commit");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(workspace_id, batch_id).await?;

        #[derive(db::FromRow)]
        struct CorrectiveRow {
            batch_kind: String,
            parent_batch_id: Option<Uuid>,
            root_batch_id: Uuid,
            status: String,
            batch_config_json: Value,
        }
        let corrective: Option<CorrectiveRow> = db::query!(
            "SELECT batch_kind, parent_batch_id, root_batch_id, status, batch_config_json
             FROM migration_batches
             WHERE workspace_id = {workspace_id} AND id = {corrective_batch_id}"
        )
        .select_one_as()
        .await?;
        let Some(corrective) = corrective else {
            return Err(conflict("corrective remediation batch is missing"));
        };
        if corrective.batch_kind != "corrective_remediation"
            || corrective.parent_batch_id != Some(batch_id)
            || corrective.root_batch_id != batch.root_batch_id
            || corrective.status != "verified"
        {
            return Err(conflict(
                "remediated post-commit verification requires a verified corrective child of the same root chain",
            ));
        }
        let corrective_report_id = corrective.batch_config_json["remediates_verification_report_id"]
            .as_str()
            .and_then(|value| value.parse::<Uuid>().ok());
        if corrective_report_id != Some(remediates_report_id) {
            return Err(conflict(
                "corrective remediation child is not immutably bound to the failed or unresolved report being remediated",
            ));
        }

        #[derive(db::FromRow)]
        struct RemediatedReportRow {
            batch_id: Uuid,
            verification_type: String,
            overall_result: String,
        }
        let remediated: Option<RemediatedReportRow> = db::query!(
            "SELECT batch_id, verification_type, overall_result
             FROM migration_verification_reports
             WHERE workspace_id = {workspace_id} AND id = {remediates_report_id}"
        )
        .select_one_as()
        .await?;
        let Some(remediated) = remediated else {
            return Err(conflict("remediated post-commit verification report is missing"));
        };
        if remediated.batch_id != batch_id
            || remediated.verification_type != "post_commit_verification"
            || !matches!(remediated.overall_result.as_str(), "failed" | "unresolved")
        {
            return Err(conflict(
                "remediated verification must reference the failed or unresolved post-commit report being remediated",
            ));
        }

        let operation_key = format!("verify-post-commit-remediation-{corrective_batch_id}");
        let request_sha256 = dependency_input_sha256(&json!({
            "batch_id": batch_id,
            "corrective_remediation_batch_id": corrective_batch_id,
            "operation_type": "verify_post_commit",
            "remediates_verification_report_id": remediates_report_id,
            "root_chain_reverification": true,
            "verifier_version": VERIFIER_VERSION,
            "rule_version": RULE_VERSION,
            "schema_version": SCHEMA_VERSION,
        }));
        let existing: Option<OperationRow> = db::query!(
            "SELECT id, status, request_sha256, attempt_count
             FROM migration_operations
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {operation_key}"
        )
        .select_one_as()
        .await?;
        if let Some(operation) = existing {
            if operation.request_sha256 != request_sha256 {
                return Err(conflict(
                    "remediated verification operation request hash does not match the stored immutable operation",
                ));
            }
            if operation.status == "succeeded" {
                return load_replay_result(workspace_id, batch_id, operation.id).await;
            }
            return Err(conflict(
                "remediated verification operation exists in a non-terminal state and cannot be replayed exactly",
            ));
        }

        prepare_batch_for_first_run(
            workspace_id,
            batch_id,
            actor_user_id,
            VerificationKind::PostCommit,
            &batch,
        )
        .await?;
        validate_operation_prerequisites(workspace_id, &batch, VerificationKind::PostCommit).await?;
        let ordering_index: i32 = db::query!(
            "SELECT COALESCE(max(ordering_index), 0) + 1
             FROM migration_operations
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}"
        )
        .scalar()
        .await?
        .unwrap_or(1);
        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, {operation_key}, 'verify_post_commit', {ordering_index},
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
        insert_operation_dependencies(workspace_id, batch_id, operation_id, VerificationKind::PostCommit).await?;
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
        execute_verification(
            workspace_id,
            batch_id,
            actor_user_id,
            VerificationKind::PostCommit,
            batch,
            operation_id,
            1,
            Some(RemediationVerificationProvenance {
                corrective_batch_id,
                remediates_report_id,
            }),
        )
        .await
    }

    /// Must run inside `with_workspace_context`.
    pub async fn verify_final_cutover(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<VerificationRunResult> {
        run(workspace_id, batch_id, actor_user_id, VerificationKind::FinalCutover).await
    }

    /// Must run inside `with_workspace_context`. Acceptance is immutable signer evidence and,
    /// when it completes the exact documented-difference report, finishes the lifecycle transition
    /// in the same serialized tenant transaction.
    pub async fn accept_documented_difference(
        input: VerificationAcceptanceInput,
    ) -> laravel::Result<VerificationAcceptanceResult> {
        let workspace_id = input.workspace_id;
        let report_id = input.verification_report_id;
        let actor_user_id = input.actor_user_id;
        let role: Option<String> = db::query!(
            "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
        )
        .scalar()
        .await?;
        let Some(role) = role else {
            return Err(laravel::abort_with(
                StatusCode::FORBIDDEN,
                "only workspace members may accept migration verification differences",
            ));
        };
        if !matches!(role.as_str(), "owner" | "accountant") {
            return Err(laravel::abort_with(
                StatusCode::FORBIDDEN,
                "documented migration differences require owner or accountant acceptance",
            ));
        }
        if input.reason.trim().is_empty() {
            return Err(unprocessable(
                "documented-difference acceptance requires a human-readable reason",
            ));
        }
        let acceptance_scope = input
            .acceptance_scope
            .unwrap_or_else(|| json!({"scope": "entire_exact_report"}));
        if !acceptance_scope.is_object() {
            return Err(unprocessable(
                "documented-difference acceptance scope must be a JSON object",
            ));
        }
        let Some(scope_object) = acceptance_scope.as_object() else {
            return Err(unprocessable(
                "documented-difference acceptance scope must be a JSON object",
            ));
        };
        if let Some(unknown_key) = scope_object
            .keys()
            .find(|key| !matches!(key.as_str(), "scope" | "exception_ids" | "control_total_ids"))
        {
            return Err(unprocessable(format!(
                "documented-difference acceptance scope contains unsupported key {unknown_key}"
            )));
        }
        let entire_report = acceptance_scope.get("scope").and_then(Value::as_str) == Some("entire_exact_report");
        let mut scoped_exception_ids = Vec::new();
        let mut scoped_control_ids = Vec::new();
        if scope_object.contains_key("scope") && !entire_report {
            return Err(unprocessable(
                "documented-difference acceptance scope must name the entire exact report or use explicit exception/control-total rows",
            ));
        }
        if !entire_report {
            for (key, target) in [
                ("exception_ids", &mut scoped_exception_ids),
                ("control_total_ids", &mut scoped_control_ids),
            ] {
                if let Some(values) = acceptance_scope.get(key) {
                    let Some(values) = values.as_array() else {
                        return Err(unprocessable(format!(
                            "documented-difference acceptance scope field {key} must be an array of UUIDs"
                        )));
                    };
                    for value in values {
                        let Some(text) = value.as_str() else {
                            return Err(unprocessable(format!(
                                "documented-difference acceptance scope field {key} must contain only UUID strings"
                            )));
                        };
                        let Ok(id) = Uuid::parse_str(text) else {
                            return Err(unprocessable(format!(
                                "documented-difference acceptance scope field {key} contains a malformed UUID"
                            )));
                        };
                        target.push(id);
                    }
                }
            }
            if scoped_exception_ids.is_empty() && scoped_control_ids.is_empty() {
                return Err(unprocessable(
                    "documented-difference acceptance scope must be the entire exact report or explicitly identify exception/control-total rows",
                ));
            }
        } else if scope_object.contains_key("exception_ids") || scope_object.contains_key("control_total_ids") {
            return Err(unprocessable(
                "entire-report documented-difference acceptance cannot also contain narrower exception or control scopes",
            ));
        }
        let lock_key = format!("migration-verification-acceptance:{workspace_id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;

        #[derive(db::FromRow)]
        struct AcceptanceReportRow {
            batch_id: Uuid,
            verification_type: String,
            overall_result: String,
            report_sha256: String,
        }
        let report: AcceptanceReportRow = db::query!(
            "SELECT batch_id, verification_type, overall_result, report_sha256
             FROM migration_verification_reports
             WHERE workspace_id = {workspace_id} AND id = {report_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration verification report not found"))?;
        if report.overall_result != "documented_difference" {
            return Err(conflict(
                "verification acceptance is valid only for an exact documented-difference report",
            ));
        }
        let batch_status: String = db::query!(
            "SELECT status FROM migration_batches
             WHERE workspace_id = {workspace_id} AND id = {report.batch_id}
             FOR UPDATE"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))?;

        let existing: Option<Uuid> = db::query!(
            "SELECT id FROM migration_verification_acceptances
             WHERE workspace_id = {workspace_id}
               AND verification_report_id = {report_id}
               AND report_sha256 = {report.report_sha256}
               AND acceptance_scope_json = {acceptance_scope}::jsonb
               AND reason = {input.reason}
               AND signer_user_id = {actor_user_id}
               AND signer_capability = {role}
             LIMIT 1"
        )
        .scalar()
        .await?;
        let (acceptance_id, idempotent_replay) = if let Some(existing) = existing {
            (existing, true)
        } else {
            let acceptance_id = str::uuid();
            let correlation_id = str::uuid();
            db::query!(
                "INSERT INTO migration_verification_acceptances (
                     id, workspace_id, verification_report_id, report_sha256, acceptance_scope_json,
                     reason, corrective_fallback_expectation, signer_user_id, signer_capability, correlation_id
                 ) VALUES (
                     {acceptance_id}, {workspace_id}, {report_id}, {report.report_sha256}, {acceptance_scope}::jsonb,
                     {input.reason}, {input.corrective_fallback_expectation}, {actor_user_id}, {role}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
            (acceptance_id, false)
        };

        let resolution_evidence = json!({
            "acceptance_id": acceptance_id,
            "verification_report_id": report_id,
            "report_sha256": report.report_sha256,
            "acceptance_scope": acceptance_scope,
            "reason": input.reason,
        });
        let acceptance_correlation_id = str::uuid();
        if !idempotent_replay && entire_report {
            db::query!(
                "UPDATE migration_exceptions
                 SET status = 'accepted', resolution_evidence_json = {resolution_evidence},
                     version = version + 1, actor_type = 'user', actor_user_id = {actor_user_id},
                     correlation_id = {acceptance_correlation_id}, updated_at = now()
                 WHERE workspace_id = {workspace_id}
                   AND verification_report_id = {report_id}
                   AND status IN ('open', 'acknowledged')"
            )
            .statement()
            .await?;
        } else if !idempotent_replay {
            for exception_id in scoped_exception_ids {
                let updated: Option<Uuid> = db::query!(
                    "UPDATE migration_exceptions
                     SET status = 'accepted', resolution_evidence_json = {resolution_evidence},
                         version = version + 1, actor_type = 'user', actor_user_id = {actor_user_id},
                         correlation_id = {acceptance_correlation_id}, updated_at = now()
                     WHERE workspace_id = {workspace_id}
                       AND verification_report_id = {report_id}
                       AND id = {exception_id}
                       AND status IN ('open', 'acknowledged')
                     RETURNING id"
                )
                .scalar()
                .await?;
                if updated.is_none() {
                    return Err(unprocessable(
                        "documented-difference acceptance scope references no open exception in the exact report",
                    ));
                }
            }
            for control_total_id in scoped_control_ids {
                let control_result: Option<String> = db::query!(
                    "SELECT result FROM migration_control_totals
                     WHERE workspace_id = {workspace_id}
                       AND verification_report_id = {report_id}
                       AND id = {control_total_id}"
                )
                .scalar()
                .await?;
                if control_result.as_deref() != Some("documented_difference") {
                    return Err(unprocessable(
                        "documented-difference acceptance scope must reference a documented-difference control total in the exact report",
                    ));
                }
                let updated: Vec<Uuid> = db::query!(
                    "UPDATE migration_exceptions
                     SET status = 'accepted', resolution_evidence_json = {resolution_evidence},
                         version = version + 1, actor_type = 'user', actor_user_id = {actor_user_id},
                         correlation_id = {acceptance_correlation_id}, updated_at = now()
                     WHERE workspace_id = {workspace_id}
                       AND verification_report_id = {report_id}
                       AND control_total_id = {control_total_id}
                       AND status IN ('open', 'acknowledged')
                     RETURNING id"
                )
                .select_as()
                .await?;
                if updated.is_empty() {
                    return Err(unprocessable(
                        "documented-difference acceptance scope references no open exception for the exact control total",
                    ));
                }
            }
        }
        let unresolved_difference_count: i64 = db::query!(
            "SELECT COUNT(*)::bigint FROM migration_exceptions
             WHERE workspace_id = {workspace_id}
               AND verification_report_id = {report_id}
               AND status IN ('open', 'acknowledged')"
        )
        .scalar()
        .await?
        .unwrap_or(0);

        let batch_status = if unresolved_difference_count != 0 {
            batch_status
        } else {
            match (report.verification_type.as_str(), batch_status.as_str()) {
                ("post_commit_verification", "verifying") => {
                    transition_batch(
                        workspace_id,
                        report.batch_id,
                        "verifying",
                        "verified",
                        actor_user_id,
                        Some(report_id),
                    )
                    .await?;
                    "verified".to_string()
                }
                ("final_cutover_verification", _) => batch_status,
                _ => batch_status,
            }
        };

        Ok(VerificationAcceptanceResult {
            acceptance_id,
            verification_report_id: report_id,
            batch_id: report.batch_id,
            batch_status,
            idempotent_replay,
        })
    }
}

async fn run(
    workspace_id: Uuid,
    batch_id: Uuid,
    actor_user_id: i64,
    kind: VerificationKind,
) -> laravel::Result<VerificationRunResult> {
    validate_actor(workspace_id, actor_user_id, kind).await?;
    let lock_key = format!("migration-verification:{}:{workspace_id}", kind.operation_type());
    db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
        .statement()
        .await?;
    let batch = load_batch_for_update(workspace_id, batch_id).await?;
    if kind == VerificationKind::PostCommit {
        let corrective_lineage_exists: bool = db::query!(
            "SELECT EXISTS (
                 SELECT 1
                 FROM migration_batches corrective
                 WHERE corrective.workspace_id = {workspace_id}
                   AND corrective.parent_batch_id = {batch_id}
                   AND corrective.batch_kind = 'corrective_remediation'
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if corrective_lineage_exists {
            return Err(conflict(
                "plain post-commit verification is unavailable once corrective remediation lineage exists; use remediated root-chain verification",
            ));
        }
    }
    let request_sha256 = dependency_input_sha256(&json!({
        "batch_id": batch_id,
        "operation_type": kind.operation_type(),
        "verifier_version": VERIFIER_VERSION,
        "rule_version": RULE_VERSION,
        "schema_version": SCHEMA_VERSION,
    }));

    if let Some(operation) = load_operation(workspace_id, batch_id, kind).await? {
        if operation.request_sha256 != request_sha256 {
            return Err(conflict(
                "migration verification operation request hash does not match the stored immutable operation",
            ));
        }
        if operation.status == "succeeded" {
            return load_replay_result(workspace_id, batch_id, operation.id).await;
        }
        if operation.status != "failed" {
            return Err(conflict(
                "migration verification operation exists in a non-terminal state and cannot be replayed exactly",
            ));
        }
        validate_batch_status_for_retry(kind, &batch)?;
        validate_operation_prerequisites(workspace_id, &batch, kind).await?;
        transition_operation(
            workspace_id,
            batch_id,
            operation.id,
            "failed",
            "running",
            operation.attempt_count,
            operation.attempt_count + 1,
            None,
            None,
            actor_user_id,
        )
        .await?;
        execute_verification(
            workspace_id,
            batch_id,
            actor_user_id,
            kind,
            batch,
            operation.id,
            operation.attempt_count + 1,
            None,
        )
        .await
    } else {
        prepare_batch_for_first_run(workspace_id, batch_id, actor_user_id, kind, &batch).await?;
        validate_operation_prerequisites(workspace_id, &batch, kind).await?;
        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        let operation_key = kind.operation_key();
        let operation_type = kind.operation_type();
        let ordering_index = kind.ordering_index();
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, {operation_key}, {operation_type}, {ordering_index},
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
        insert_operation_dependencies(workspace_id, batch_id, operation_id, kind).await?;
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
        execute_verification(
            workspace_id,
            batch_id,
            actor_user_id,
            kind,
            batch,
            operation_id,
            1,
            None,
        )
        .await
    }
}

async fn resolve_superseded_verification_exceptions(
    workspace_id: Uuid,
    batch_id: Uuid,
    report_id: Uuid,
    kind: VerificationKind,
    exception_specs: &[ExceptionSpec],
    actor_user_id: i64,
) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct PriorExceptionRow {
        id: Uuid,
        reason_code: String,
        object_identity_id: Option<Uuid>,
        migration_object_id: Option<Uuid>,
    }
    let report_type = kind.report_type();
    let prior_rows: Vec<PriorExceptionRow> = db::query!(
        "SELECT exceptions.id, exceptions.reason_code, exceptions.object_identity_id, exceptions.migration_object_id
         FROM migration_exceptions exceptions
         JOIN migration_verification_reports reports
           ON reports.workspace_id = exceptions.workspace_id
          AND reports.id = exceptions.verification_report_id
         WHERE exceptions.workspace_id = {workspace_id}
           AND exceptions.batch_id = {batch_id}
           AND reports.verification_type = {report_type}
           AND reports.id <> {report_id}
           AND exceptions.status IN ('open', 'acknowledged')
         ORDER BY exceptions.id ASC"
    )
    .select_as()
    .await?;
    for row in prior_rows {
        let still_present = exception_specs.iter().any(|exception| {
            exception.reason_code == row.reason_code
                && exception.object_identity_id == row.object_identity_id
                && exception.migration_object_id == row.migration_object_id
        });
        if still_present {
            continue;
        }
        let resolution_evidence = json!({
            "resolution": "superseded_verification_passed_or_no_longer_raises_this_exception",
            "resolution_verification_report_id": report_id,
        });
        let correlation_id = str::uuid();
        db::query!(
            "UPDATE migration_exceptions
             SET status = 'resolved', resolution_evidence_json = {resolution_evidence},
                 version = version + 1, actor_type = 'system', actor_user_id = {actor_user_id},
                 correlation_id = {correlation_id}, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {row.id}"
        )
        .statement()
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_verification(
    workspace_id: Uuid,
    batch_id: Uuid,
    actor_user_id: i64,
    kind: VerificationKind,
    batch: BatchRow,
    operation_id: Uuid,
    attempt_count: i32,
    remediation_provenance: Option<RemediationVerificationProvenance>,
) -> laravel::Result<VerificationRunResult> {
    let correlation_id = str::uuid();
    let input = build_input_snapshot(workspace_id, batch_id, &batch, kind).await?;
    let input_snapshot_id = str::uuid();
    db::query!(
        "INSERT INTO migration_verification_input_snapshots (
             id, workspace_id, batch_id, canonical_inputs_json, object_chain_heads_json,
             mapping_decisions_json, effective_target_links_json, target_references_json,
             artifact_references_json, period_start, period_end, currency_code,
             verifier_version, rule_version, schema_version, canonical_snapshot_sha256,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {input_snapshot_id}, {workspace_id}, {batch_id}, {input.canonical_inputs}, {input.object_chain_heads},
             {input.mapping_decisions}, {input.effective_target_links}, {input.target_references},
             {input.artifact_references}, {input.period_start}, {input.period_end}, {input.currency_code},
             {VERIFIER_VERSION}, {RULE_VERSION}, {SCHEMA_VERSION}, {input.canonical_hash},
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;

    let mut computation = match kind {
        VerificationKind::PreCommit => compute_pre_commit(workspace_id, batch_id, &batch).await,
        VerificationKind::PostCommit | VerificationKind::FinalCutover => {
            compute_post_commit(workspace_id, &batch, kind).await
        }
    };
    if computation.control_specs.is_empty() && computation.exception_specs.is_empty() {
        computation.exception_specs.push(ExceptionSpec::critical(
            "verification_no_controls",
            "verification produced no control totals or validation checks; the report cannot evidence migration correctness",
            None,
            None,
            None,
        ));
    }

    let critical_count = computation
        .exception_specs
        .iter()
        .filter(|exception| exception.severity == "critical")
        .count() as i32;
    let blocking_count = computation
        .exception_specs
        .iter()
        .filter(|exception| exception.status == "open" && exception.severity != "info")
        .count() as i32;
    let mut overall_result = computation.overall_result();
    if remediation_provenance.is_some() && overall_result == "passed" {
        overall_result = "passed_with_remediation".to_string();
    }
    let remediation_disclosure = remediation_provenance.map(|provenance| {
        json!({
            "corrective_remediation_batch_id": provenance.corrective_batch_id,
            "remediates_verification_report_id": provenance.remediates_report_id,
            "root_chain_scope": "original and corrective batches",
            "truthfulness": "the original failed report remains immutable; this report is passed_with_remediation rather than plain passed",
        })
    });
    let summary_json = json!({
        "operation_id": operation_id,
        "attempt_count": attempt_count,
        "comparison_convention": "functional_currency_exact_scale8_debit_credit",
        "control_totals": computation.summary_counts(),
        "unmigrated_objects": computation.unmigrated_objects,
        "verifier_version": VERIFIER_VERSION,
        "rule_version": RULE_VERSION,
        "schema_version": SCHEMA_VERSION,
        "zero_tolerance_policy": ZERO_TOLERANCE_POLICY,
        "corrective_remediation": remediation_disclosure,
    });
    let report_hash_input = json!({
        "batch_id": batch_id,
        "verification_type": kind.report_type(),
        "input_snapshot_sha256": input.canonical_hash,
        "overall_result": overall_result,
        "summary": summary_json,
        "controls": computation.control_specs.iter().map(ControlSpec::canonical_json).collect::<Vec<_>>(),
        "exceptions": computation.exception_specs.iter().map(ExceptionSpec::canonical_json).collect::<Vec<_>>(),
    });
    let report_sha256 = dependency_input_sha256(&report_hash_input);
    let report_id = str::uuid();
    let verification_type = kind.report_type();
    let corrective_remediation_batch_id = if overall_result == "passed_with_remediation" {
        remediation_provenance.map(|provenance| provenance.corrective_batch_id)
    } else {
        None
    };
    let remediates_verification_report_id = if overall_result == "passed_with_remediation" {
        remediation_provenance.map(|provenance| provenance.remediates_report_id)
    } else {
        None
    };
    db::query!(
        "INSERT INTO migration_verification_reports (
             id, workspace_id, batch_id, operation_id, verification_type, verifier_version, rules_version,
             started_at, finished_at, overall_result, corrective_remediation_batch_id,
             remediates_verification_report_id, critical_count, blocking_count,
             summary_json, report_sha256, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {report_id}, {workspace_id}, {batch_id}, {operation_id}, {verification_type}, {VERIFIER_VERSION}, {RULE_VERSION},
             now(), now(), {overall_result}, {corrective_remediation_batch_id},
             {remediates_verification_report_id}, {critical_count}, {blocking_count},
             {summary_json}, {report_sha256}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let report_input_id = str::uuid();
    db::query!(
        "INSERT INTO migration_verification_report_inputs (
             id, workspace_id, verification_report_id, input_snapshot_id, position
         ) VALUES ({report_input_id}, {workspace_id}, {report_id}, {input_snapshot_id}, 1)"
    )
    .insert()
    .await?;

    let mut control_ids = Vec::with_capacity(computation.control_specs.len());
    for control in &computation.control_specs {
        let control_id = str::uuid();
        let expected_value = control.expected_value.clone();
        let actual_value = control.actual_value.clone();
        let delta_value = match (&control.expected_value, &control.actual_value) {
            (Some(expected), Some(actual)) => Some((actual.clone() - expected.clone()).round(MONEY_SCALE)),
            _ => None,
        };
        let count_delta = match (control.expected_count, control.actual_count) {
            (Some(expected), Some(actual)) => Some(actual - expected),
            _ => None,
        };
        let tolerance_policy = json!({
            "policy": ZERO_TOLERANCE_POLICY,
            "scale": MONEY_SCALE,
            "comparison": control.canonical_json(),
        });
        db::query!(
            "INSERT INTO migration_control_totals (
                 id, workspace_id, batch_id, verification_report_id, report_kind,
                 subject_type, subject_key, measure, period_start, period_end, currency_code, accounting_basis,
                 expected_value, actual_value, delta_value, expected_count, actual_count, count_delta,
                 canonical_comparison_sha256, tolerance_policy_json, result
             ) VALUES (
                 {control_id}, {workspace_id}, {batch_id}, {report_id}, {control.report_kind},
                 {control.subject_type}, {control.subject_key}, {control.measure}, {control.period_start}, {control.period_end},
                 {control.currency_code}, {control.accounting_basis}, {expected_value}, {actual_value}, {delta_value},
                 {control.expected_count}, {control.actual_count}, {count_delta},
                 {control.canonical_hash}, {tolerance_policy}, {control.result}
             )"
        )
        .insert()
        .await?;
        control_ids.push(control_id);
    }

    for exception in &computation.exception_specs {
        let exception_id = str::uuid();
        let control_total_id = exception
            .control_index
            .and_then(|index| control_ids.get(index))
            .copied();
        db::query!(
            "INSERT INTO migration_exceptions (
                 id, workspace_id, batch_id, verification_report_id, control_total_id,
                 object_identity_id, migration_object_id, severity, reason_code, status,
                 owner_explanation, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {exception_id}, {workspace_id}, {batch_id}, {report_id}, {control_total_id},
                 {exception.object_identity_id}, {exception.migration_object_id}, {exception.severity}, {exception.reason_code},
                 {exception.status}, {exception.owner_explanation}, 'system', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
    }

    if matches!(kind, VerificationKind::PreCommit | VerificationKind::FinalCutover) {
        resolve_superseded_verification_exceptions(
            workspace_id,
            batch_id,
            report_id,
            kind,
            &computation.exception_specs,
            actor_user_id,
        )
        .await?;
    }

    let result_json = json!({
        "batch_id": batch_id,
        "operation_id": operation_id,
        "verification_report_id": report_id,
        "input_snapshot_id": input_snapshot_id,
        "verification_type": kind.report_type(),
        "overall_result": overall_result,
        "critical_count": critical_count,
        "blocking_count": blocking_count,
        "control_total_count": computation.control_specs.len(),
        "exception_count": computation.exception_specs.len(),
        "report_sha256": report_sha256,
        "input_snapshot_sha256": input.canonical_hash,
    });
    let result_sha256 = dependency_input_sha256(&result_json);
    let retryable_failure = (kind == VerificationKind::PreCommit && overall_result != "passed")
        || (kind == VerificationKind::FinalCutover && matches!(overall_result.as_str(), "failed" | "unresolved"));
    if retryable_failure {
        let failure_reason = format!(
            "{} report completed with retryable overall result {overall_result}",
            kind.report_type()
        );
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "running",
            "failed",
            attempt_count,
            attempt_count,
            Some(result_sha256.as_str()),
            Some(failure_reason.as_str()),
            actor_user_id,
        )
        .await?;
    } else {
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "running",
            "succeeded",
            attempt_count,
            attempt_count,
            Some(result_sha256.as_str()),
            None,
            actor_user_id,
        )
        .await?;
    }

    let batch_status = apply_batch_truth_transition(
        workspace_id,
        batch_id,
        actor_user_id,
        kind,
        batch.batch_kind.as_str(),
        overall_result.as_str(),
        report_id,
    )
    .await?;

    Ok(VerificationRunResult {
        batch_id,
        operation_id,
        verification_report_id: report_id,
        input_snapshot_id,
        verification_type: kind.report_type().to_string(),
        overall_result,
        batch_status,
        critical_count,
        blocking_count,
        control_total_count: computation.control_specs.len() as i64,
        exception_count: computation.exception_specs.len() as i64,
        report_sha256,
        input_snapshot_sha256: input.canonical_hash,
        idempotent_replay: false,
    })
}

#[derive(db::FromRow)]
struct BatchRow {
    id: Uuid,
    status: String,
    root_batch_id: Uuid,
    batch_kind: String,
    migration_mode: String,
    cutoff_date: Date,
    functional_currency: String,
    operation_window_start: Option<Date>,
    operation_window_end: Option<Date>,
}

impl BatchRow {
    fn journal_batch_row(&self) -> JournalBatchRow {
        JournalBatchRow {
            status: self.status.clone(),
            root_batch_id: self.root_batch_id,
            batch_kind: self.batch_kind.clone(),
            migration_mode: self.migration_mode.clone(),
            cutoff_date: self.cutoff_date,
            functional_currency: self.functional_currency.clone(),
        }
    }
}

async fn load_batch_for_update(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT id, status, root_batch_id, batch_kind, migration_mode, cutoff_date, functional_currency,
                operation_window_start, operation_window_end
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

async fn validate_actor(workspace_id: Uuid, actor_user_id: i64, kind: VerificationKind) -> laravel::Result<()> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    let Some(role) = role else {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only workspace members may run migration verification",
        ));
    };
    let allowed = if kind == VerificationKind::PreCommit {
        matches!(role.as_str(), "owner" | "admin" | "accountant")
    } else {
        matches!(role.as_str(), "owner" | "accountant")
    };
    if !allowed {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "migration verification requires an owner, admin, or accountant workspace member",
        ));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct OperationRow {
    id: Uuid,
    status: String,
    request_sha256: String,
    attempt_count: i32,
}

async fn load_operation(
    workspace_id: Uuid,
    batch_id: Uuid,
    kind: VerificationKind,
) -> laravel::Result<Option<OperationRow>> {
    let operation_key = kind.operation_key();
    db::query!(
        "SELECT id, status, request_sha256, attempt_count
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {operation_key}"
    )
    .select_one_as()
    .await
}

fn final_cutover_evidence_status_eligible(status: &str) -> bool {
    matches!(
        status,
        "received"
            | "normalizing"
            | "mapping_review"
            | "validating"
            | "ready_for_commit"
            | "committing"
            | "committed"
            | "verifying"
            | "verified"
            | "remediation_required"
            | "remediating"
            | "parallel_running"
    )
}

fn validate_batch_status_for_retry(kind: VerificationKind, batch: &BatchRow) -> laravel::Result<()> {
    let valid = match kind {
        VerificationKind::PreCommit => batch.status == "validating",
        VerificationKind::PostCommit => matches!(batch.status.as_str(), "committed" | "verifying"),
        VerificationKind::FinalCutover => final_cutover_evidence_status_eligible(&batch.status),
    };
    if !valid {
        return Err(conflict(format!(
            "{} operation cannot retry while batch status is {}",
            kind.operation_type(),
            batch.status
        )));
    }
    Ok(())
}

async fn prepare_batch_for_first_run(
    workspace_id: Uuid,
    batch_id: Uuid,
    actor_user_id: i64,
    kind: VerificationKind,
    batch: &BatchRow,
) -> laravel::Result<()> {
    match kind {
        VerificationKind::PreCommit => {
            if batch.status == "mapping_review" {
                transition_batch(
                    workspace_id,
                    batch_id,
                    "mapping_review",
                    "validating",
                    actor_user_id,
                    None,
                )
                .await?;
            } else if batch.status != "validating" {
                return Err(unprocessable(
                    "pre-commit validation requires the batch to be in mapping_review or validating status",
                ));
            }
        }
        VerificationKind::PostCommit => {
            if batch.batch_kind != "initial_migration" && batch.batch_kind != "corrective_remediation" {
                return Err(conflict(
                    "post-commit verification is limited to migration and corrective-remediation batches before cutover lanes",
                ));
            }
            if batch.status == "committed" {
                transition_batch(workspace_id, batch_id, "committed", "verifying", actor_user_id, None).await?;
            } else if batch.status == "remediating" {
                transition_batch(workspace_id, batch_id, "remediating", "verifying", actor_user_id, None).await?;
            } else if batch.status != "verifying" {
                return Err(unprocessable(
                    "post-commit verification requires the batch to be in committed, remediating, or verifying status",
                ));
            }
        }
        VerificationKind::FinalCutover => {
            if !matches!(batch.batch_kind.as_str(), "final_archive" | "cutover") {
                return Err(conflict(
                    "final-cutover verification requires a final archive or cutover batch",
                ));
            }
            if !final_cutover_evidence_status_eligible(&batch.status) {
                return Err(unprocessable(
                    "final-cutover evidence verification requires a nonterminal archive/cutover batch and never asserts final readiness",
                ));
            }
        }
    }
    Ok(())
}

async fn validate_operation_prerequisites(
    workspace_id: Uuid,
    batch: &BatchRow,
    kind: VerificationKind,
) -> laravel::Result<()> {
    if kind == VerificationKind::PreCommit {
        return Ok(());
    }
    let root_batch_id = batch.root_batch_id;
    for (operation_type, corrective_operation_type, object_type_a, object_type_b, label) in [
        (
            "commit_journal_history",
            "reverse_committed_journal",
            "journal_entry",
            "opening_balance",
            "journal-history commit",
        ),
        (
            "stage_bank_transactions",
            "remediate_committed_staging",
            "bank_transaction",
            "bank_transaction",
            "bank-transaction staging",
        ),
    ] {
        let missing_batch_count: i64 = db::query!(
            "SELECT COUNT(DISTINCT objects.batch_id)::bigint
             FROM migration_objects objects
             JOIN migration_object_identities identities
               ON identities.workspace_id = objects.workspace_id
              AND identities.id = objects.object_identity_id
             JOIN migration_object_states states
               ON states.workspace_id = objects.workspace_id
              AND states.object_identity_id = objects.object_identity_id
              AND states.current_migration_object_id = objects.id
             WHERE objects.workspace_id = {workspace_id}
               AND identities.root_batch_id = {root_batch_id}
               AND objects.source_object_type IN ({object_type_a}, {object_type_b})
               AND NOT EXISTS (
                   SELECT 1 FROM migration_operations operations
                   WHERE operations.workspace_id = objects.workspace_id
                     AND operations.batch_id = objects.batch_id
                     AND operations.operation_type IN ({operation_type}, {corrective_operation_type})
                     AND operations.status = 'succeeded'
               )"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        if missing_batch_count != 0 {
            return Err(conflict(format!(
                "migration verification requires successful {label} for every current evidence batch in the root chain"
            )));
        }
    }

    if kind == VerificationKind::PostCommit {
        let precommit_operation_missing: bool = db::query!(
            "SELECT NOT EXISTS(
                SELECT 1 FROM migration_operations
                WHERE workspace_id = {workspace_id}
                  AND batch_id = {batch.id}
                  AND operation_type = 'validate_pre_commit'
                  AND status = 'succeeded'
            )"
        )
        .scalar()
        .await?
        .unwrap_or(true);
        if precommit_operation_missing {
            return Err(conflict(
                "post-commit verification requires a successful same-batch pre-commit validation operation",
            ));
        }
    }

    if kind == VerificationKind::FinalCutover {
        let unverified_batch_count: i64 = db::query!(
            "SELECT COUNT(*)::bigint
             FROM migration_batches batches
             WHERE batches.workspace_id = {workspace_id}
               AND batches.root_batch_id = {batch.root_batch_id}
               AND batches.batch_kind IN ('initial_migration', 'delta_refresh', 'corrective_remediation')
               AND COALESCE(batches.terminal_chain_effect, '') NOT IN ('non_authoritative', 'superseded')
               AND NOT EXISTS (
                   SELECT 1 FROM migration_operations operations
                   WHERE operations.workspace_id = batches.workspace_id
                     AND operations.batch_id = batches.id
                     AND operations.operation_type = 'verify_post_commit'
                     AND operations.status = 'succeeded'
               )"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        if unverified_batch_count != 0 {
            return Err(conflict(
                "final-cutover evidence verification requires successful post-commit verification for every effective migration batch in the root chain",
            ));
        }
    }

    let missing_reference_batch_count: i64 = db::query!(
        "SELECT COUNT(DISTINCT objects.batch_id)::bigint
         FROM migration_objects objects
         JOIN migration_object_identities identities
           ON identities.workspace_id = objects.workspace_id
          AND identities.id = objects.object_identity_id
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND objects.source_object_type <> 'unsupported'
           AND NOT EXISTS (
               SELECT 1 FROM migration_batches object_batches
               WHERE object_batches.workspace_id = objects.workspace_id
                 AND object_batches.id = objects.batch_id
                 AND object_batches.batch_kind = 'corrective_remediation'
           )
           AND NOT EXISTS (
               SELECT 1 FROM migration_operations operations
               WHERE operations.workspace_id = objects.workspace_id
                 AND operations.batch_id = objects.batch_id
                 AND operations.operation_type = 'apply_reference_data'
                 AND operations.status = 'succeeded'
           )"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    if missing_reference_batch_count != 0 {
        return Err(conflict(
            "migration verification requires successful reference-data application for every current evidence batch in the root chain",
        ));
    }
    Ok(())
}

async fn insert_operation_dependencies(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    kind: VerificationKind,
) -> laravel::Result<()> {
    let operation_types: Vec<&str> = match kind {
        VerificationKind::PreCommit => vec!["normalize"],
        VerificationKind::PostCommit => vec![
            "normalize",
            "validate_pre_commit",
            "apply_reference_data",
            "commit_journal_history",
            "stage_bank_transactions",
            "reverse_committed_journal",
            "remediate_committed_staging",
        ],
        VerificationKind::FinalCutover => vec!["normalize", "verify_post_commit"],
    };
    for operation_type in operation_types {
        let dependencies: Vec<Uuid> = db::query!(
            "SELECT id FROM migration_operations
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = {operation_type}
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

async fn transition_batch(
    workspace_id: Uuid,
    batch_id: Uuid,
    previous_status: &str,
    next_status: &str,
    actor_user_id: i64,
    verification_report_id: Option<Uuid>,
) -> laravel::Result<()> {
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_batch_events (
             id, workspace_id, batch_id, event_type, previous_status, next_status,
             batch_version, verification_report_id, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, {next_status},
             (SELECT version + 1 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}),
             {verification_report_id}, 'user', {actor_user_id}, {correlation_id}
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
        return Err(laravel::Error::msg(format!(
            "migration batch {batch_id} was not in expected status {previous_status}"
        )));
    }
    Ok(())
}

async fn apply_batch_truth_transition(
    workspace_id: Uuid,
    batch_id: Uuid,
    actor_user_id: i64,
    kind: VerificationKind,
    _batch_kind: &str,
    overall_result: &str,
    report_id: Uuid,
) -> laravel::Result<String> {
    let current_status: String =
        db::query!("SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("migration batch disappeared during verification"))?;
    match (kind, current_status.as_str(), overall_result) {
        (VerificationKind::PreCommit, "validating", "passed") => {
            transition_batch(
                workspace_id,
                batch_id,
                "validating",
                "ready_for_commit",
                actor_user_id,
                Some(report_id),
            )
            .await?;
            Ok("ready_for_commit".to_string())
        }
        (VerificationKind::PostCommit, "verifying", "passed" | "passed_with_remediation") => {
            transition_batch(
                workspace_id,
                batch_id,
                "verifying",
                "verified",
                actor_user_id,
                Some(report_id),
            )
            .await?;
            Ok("verified".to_string())
        }
        (VerificationKind::PostCommit, "verifying", "failed" | "unresolved") => {
            transition_batch(
                workspace_id,
                batch_id,
                "verifying",
                "remediation_required",
                actor_user_id,
                Some(report_id),
            )
            .await?;
            Ok("remediation_required".to_string())
        }
        (VerificationKind::FinalCutover, _, _) => Ok(current_status),
        _ => Ok(current_status),
    }
}

#[derive(db::FromRow)]
struct ReplayReportRow {
    id: Uuid,
    input_snapshot_id: Option<Uuid>,
    verification_type: String,
    overall_result: String,
    critical_count: i32,
    blocking_count: i32,
    report_sha256: String,
}

async fn load_replay_result(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
) -> laravel::Result<VerificationRunResult> {
    let report: ReplayReportRow = db::query!(
        "SELECT id, verification_type, overall_result, critical_count, blocking_count, report_sha256,
                (SELECT input_snapshot_id FROM migration_verification_report_inputs inputs
                  WHERE inputs.workspace_id = migration_verification_reports.workspace_id
                    AND inputs.verification_report_id = migration_verification_reports.id
                  ORDER BY position ASC LIMIT 1) AS input_snapshot_id
         FROM migration_verification_reports
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_id = {operation_id}
         ORDER BY created_at DESC, id DESC LIMIT 1"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| conflict("succeeded migration verification operation is missing its immutable report"))?;
    let input_snapshot_id = report.input_snapshot_id.ok_or_else(|| {
        conflict("succeeded migration verification operation is missing its immutable input snapshot linkage")
    })?;
    let input_hash: Option<String> = db::query!(
        "SELECT canonical_snapshot_sha256 FROM migration_verification_input_snapshots
         WHERE workspace_id = {workspace_id} AND id = {input_snapshot_id}"
    )
    .scalar()
    .await?;
    let batch_status: String =
        db::query!("SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}")
            .scalar()
            .await?
            .ok_or_else(|| conflict("migration batch disappeared during verification replay"))?;
    let control_total_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_control_totals
         WHERE workspace_id = {workspace_id} AND verification_report_id = {report.id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let exception_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {report.id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    Ok(VerificationRunResult {
        batch_id,
        operation_id,
        verification_report_id: report.id,
        input_snapshot_id,
        verification_type: report.verification_type.clone(),
        overall_result: report.overall_result,
        batch_status,
        critical_count: report.critical_count,
        blocking_count: report.blocking_count,
        control_total_count,
        exception_count,
        report_sha256: report.report_sha256,
        input_snapshot_sha256: input_hash.unwrap_or_default(),
        idempotent_replay: true,
    })
}

struct InputSnapshot {
    canonical_inputs: Value,
    object_chain_heads: Value,
    mapping_decisions: Value,
    effective_target_links: Value,
    target_references: Value,
    artifact_references: Value,
    period_start: Option<Date>,
    period_end: Option<Date>,
    currency_code: Option<String>,
    canonical_hash: String,
}

#[derive(db::FromRow)]
struct ObjectHeadRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    object_version_number: i32,
    source_object_type: String,
    payload_sha256: String,
    object_dedupe_sha256: String,
    presence_state: String,
    parse_status: String,
    normalization_status: String,
    disposition: String,
    source_date: Option<Date>,
}

#[derive(db::FromRow)]
struct MappingDecisionRow {
    mapping_id: Uuid,
    mapping_version: i32,
    subject_type: String,
    subject_key: String,
    dependency_input_sha256: String,
    decision_id: Uuid,
    decision_sha256: String,
    decision_type: String,
    decision_target_type: Option<String>,
    decision_target_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct TargetLinkRow {
    id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    link_kind: String,
    target_type: String,
    link_role: String,
    link_version: i32,
    target_id: Uuid,
    target_hash_sha256: Option<String>,
    target_version: Option<i64>,
    action: String,
    assertion_state: String,
}

#[derive(db::FromRow)]
struct ArtifactRow {
    id: Uuid,
    batch_id: Uuid,
    artifact_kind: String,
    filename: Option<String>,
    byte_size: Option<i64>,
    payload_sha256: String,
    parser_version: String,
}

async fn load_object_heads_for_batch(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Vec<ObjectHeadRow>> {
    db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                objects.source_object_type,
                objects.payload_sha256,
                objects.object_dedupe_sha256,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                CASE
                    WHEN COALESCE(objects.canonical_payload_json ->> 'date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'transaction_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'transaction_date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'txn_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'txn_date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'as_of_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'as_of_date')::date
                    ELSE NULL
                END AS source_date
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await
}

async fn load_object_heads_for_root_chain(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<Vec<ObjectHeadRow>> {
    db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                objects.source_object_type,
                objects.payload_sha256,
                objects.object_dedupe_sha256,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                CASE
                    WHEN COALESCE(objects.canonical_payload_json ->> 'date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'transaction_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'transaction_date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'txn_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'txn_date')::date
                    WHEN COALESCE(objects.canonical_payload_json ->> 'as_of_date', '') ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$'
                        THEN (objects.canonical_payload_json ->> 'as_of_date')::date
                    ELSE NULL
                END AS source_date
         FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         JOIN migration_batches object_batch
           ON object_batch.workspace_id = objects.workspace_id
          AND object_batch.id = objects.batch_id
         WHERE objects.workspace_id = {workspace_id}
           AND object_batch.root_batch_id = {root_batch_id}
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await
}

async fn load_artifact_rows_for_batch(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Vec<ArtifactRow>> {
    db::query!(
        "SELECT id, batch_id, artifact_kind, filename, byte_size, payload_sha256, parser_version
         FROM migration_source_artifacts
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
         ORDER BY id ASC"
    )
    .select_as()
    .await
}

async fn load_artifact_rows_for_root_chain(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<Vec<ArtifactRow>> {
    db::query!(
        "SELECT artifacts.id, artifacts.batch_id, artifacts.artifact_kind, artifacts.filename, artifacts.byte_size,
                artifacts.payload_sha256, artifacts.parser_version
         FROM migration_source_artifacts artifacts
         JOIN migration_batches batches
           ON batches.workspace_id = artifacts.workspace_id
          AND batches.id = artifacts.batch_id
         WHERE artifacts.workspace_id = {workspace_id}
           AND batches.root_batch_id = {root_batch_id}
         ORDER BY artifacts.id ASC"
    )
    .select_as()
    .await
}

async fn build_input_snapshot(
    workspace_id: Uuid,
    batch_id: Uuid,
    batch: &BatchRow,
    kind: VerificationKind,
) -> laravel::Result<InputSnapshot> {
    let objects: Vec<ObjectHeadRow> = if kind == VerificationKind::PreCommit {
        load_object_heads_for_batch(workspace_id, batch_id).await?
    } else {
        load_object_heads_for_root_chain(workspace_id, batch.root_batch_id).await?
    };
    let object_heads = objects
        .iter()
        .map(|row| {
            json!({
                "object_identity_id": row.object_identity_id,
                "migration_object_id": row.migration_object_id,
                "object_version_number": row.object_version_number,
                "source_object_type": row.source_object_type,
                "payload_sha256": row.payload_sha256,
                "object_dedupe_sha256": row.object_dedupe_sha256,
                "presence_state": row.presence_state,
                "parse_status": row.parse_status,
                "normalization_status": row.normalization_status,
                "disposition": row.disposition,
                "source_date": row.source_date.map(|date| date.to_string()),
            })
        })
        .collect::<Vec<_>>();

    let mappings: Vec<MappingDecisionRow> = db::query!(
        "SELECT mapping.id AS mapping_id,
                mapping.mapping_version,
                mapping.subject_type,
                mapping.subject_key,
                mapping.dependency_input_sha256,
                decision.id AS decision_id,
                decision.decision_sha256,
                decision.decision_type,
                decision.decision_target_type,
                decision.decision_target_id
         FROM migration_mappings mapping
         JOIN migration_mapping_decisions decision
           ON decision.workspace_id = mapping.workspace_id
          AND decision.mapping_id = mapping.id
          AND decision.mapping_version = mapping.mapping_version
          AND decision.dependency_input_sha256 = mapping.dependency_input_sha256
         WHERE mapping.workspace_id = {workspace_id}
           AND mapping.root_batch_id = {batch.root_batch_id}
           AND mapping.status = 'approved'
           AND decision.decision_type IN ('create_new', 'reuse_existing', 'quarantine')
         ORDER BY mapping.subject_type ASC, mapping.subject_key ASC, mapping.mapping_version ASC"
    )
    .select_as()
    .await?;
    let mapping_json = mappings
        .iter()
        .map(|row| {
            json!({
                "mapping_id": row.mapping_id,
                "mapping_version": row.mapping_version,
                "subject_type": row.subject_type,
                "subject_key": row.subject_key,
                "dependency_input_sha256": row.dependency_input_sha256,
                "decision_id": row.decision_id,
                "decision_sha256": row.decision_sha256,
                "decision_type": row.decision_type,
                "decision_target_type": row.decision_target_type,
                "decision_target_id": row.decision_target_id,
            })
        })
        .collect::<Vec<_>>();

    let link_rows: Vec<TargetLinkRow> = db::query!(
        "SELECT links.id,
                links.object_identity_id,
                links.migration_object_id,
                links.link_kind,
                links.target_type,
                links.link_role,
                links.link_version,
                COALESCE(
                    links.account_id, links.party_id, links.tax_code_id, links.dimension_id,
                    links.financial_account_id, links.journal_header_id, links.journal_line_id,
                    links.ingestion_envelope_id, links.ingestion_item_id, links.reconciliation_id,
                    links.statement_line_id, links.migration_exception_id
                ) AS target_id,
                links.target_hash_sha256,
                links.target_version,
                links.action,
                links.assertion_state
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {batch.root_batch_id}
         ORDER BY links.object_identity_id ASC, links.link_kind ASC, links.target_type ASC,
                  links.link_role ASC, links.link_version ASC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest_links: BTreeMap<(Uuid, String, String, String), TargetLinkRow> = BTreeMap::new();
    for row in link_rows {
        latest_links.insert(
            (
                row.object_identity_id,
                row.link_kind.clone(),
                row.target_type.clone(),
                row.link_role.clone(),
            ),
            row,
        );
    }
    let effective_links = latest_links
        .into_values()
        .filter(|row| row.assertion_state == "linked")
        .map(|row| {
            json!({
                "id": row.id,
                "object_identity_id": row.object_identity_id,
                "migration_object_id": row.migration_object_id,
                "link_kind": row.link_kind,
                "target_type": row.target_type,
                "link_role": row.link_role,
                "link_version": row.link_version,
                "target_id": row.target_id,
                "target_hash_sha256": row.target_hash_sha256,
                "target_version": row.target_version,
                "action": row.action,
            })
        })
        .collect::<Vec<_>>();
    let target_references = effective_links
        .iter()
        .map(|row| {
            json!({
                "target_type": row["target_type"],
                "target_id": row["target_id"],
                "target_hash_sha256": row["target_hash_sha256"],
                "target_version": row["target_version"],
            })
        })
        .collect::<Vec<_>>();

    let artifacts: Vec<ArtifactRow> = if kind == VerificationKind::PreCommit {
        load_artifact_rows_for_batch(workspace_id, batch_id).await?
    } else {
        load_artifact_rows_for_root_chain(workspace_id, batch.root_batch_id).await?
    };
    let artifact_json = artifacts
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "batch_id": row.batch_id,
                "artifact_kind": row.artifact_kind,
                "filename": row.filename,
                "byte_size": row.byte_size,
                "payload_sha256": row.payload_sha256,
                "parser_version": row.parser_version,
            })
        })
        .collect::<Vec<_>>();

    let (period_start, period_end) = period_bounds(batch, &objects);
    let canonical_inputs = json!({
        "batch": {
            "id": batch_id,
            "root_batch_id": batch.root_batch_id,
            "batch_kind": batch.batch_kind,
            "migration_mode": batch.migration_mode,
            "cutoff_date": batch.cutoff_date.to_string(),
            "functional_currency": batch.functional_currency,
        },
        "verification_type": kind.report_type(),
        "source_object_references": object_heads,
        "control_policy": {
            "tolerance": ZERO_TOLERANCE_POLICY,
            "scale": MONEY_SCALE,
            "comparison_basis": "functional_currency_exact_scale8",
        },
    });
    let object_chain_heads = json!(object_heads);
    let mapping_decisions = json!(mapping_json);
    let effective_target_links = json!(effective_links);
    let target_references = json!(target_references);
    let artifact_references = json!(artifact_json);
    let canonical_hash = dependency_input_sha256(&json!({
        "canonical_inputs": canonical_inputs,
        "object_chain_heads": object_chain_heads,
        "mapping_decisions": mapping_decisions,
        "effective_target_links": effective_target_links,
        "target_references": target_references,
        "artifact_references": artifact_references,
        "period_start": period_start.map(|date| date.to_string()),
        "period_end": period_end.map(|date| date.to_string()),
        "currency_code": batch.functional_currency,
        "verifier_version": VERIFIER_VERSION,
        "rule_version": RULE_VERSION,
        "schema_version": SCHEMA_VERSION,
    }));
    Ok(InputSnapshot {
        canonical_inputs,
        object_chain_heads,
        mapping_decisions,
        effective_target_links,
        target_references,
        artifact_references,
        period_start,
        period_end,
        currency_code: Some(batch.functional_currency.clone()),
        canonical_hash,
    })
}

fn period_bounds(batch: &BatchRow, objects: &[ObjectHeadRow]) -> (Option<Date>, Option<Date>) {
    if let (Some(start), Some(end)) = (batch.operation_window_start, batch.operation_window_end) {
        return (Some(start), Some(end));
    }
    let mut dates = objects.iter().filter_map(|row| row.source_date).collect::<Vec<_>>();
    if dates.is_empty() {
        return (Some(batch.cutoff_date), Some(batch.cutoff_date));
    }
    dates.sort();
    (
        dates.first().copied(),
        dates.last().copied().or(Some(batch.cutoff_date)),
    )
}

struct Computation {
    control_specs: Vec<ControlSpec>,
    exception_specs: Vec<ExceptionSpec>,
    unmigrated_objects: Value,
}

impl Computation {
    fn overall_result(&self) -> String {
        if self
            .exception_specs
            .iter()
            .any(|exception| exception.severity == "critical" && exception.control_index.is_none())
        {
            return "failed".to_string();
        }
        if self.control_specs.iter().any(|control| control.result == "unresolved") {
            return "unresolved".to_string();
        }
        if self
            .control_specs
            .iter()
            .any(|control| control.result == "documented_difference")
        {
            return "documented_difference".to_string();
        }
        if self
            .exception_specs
            .iter()
            .any(|exception| exception.severity == "critical")
        {
            return "failed".to_string();
        }
        "passed".to_string()
    }

    fn summary_counts(&self) -> Value {
        let mut by_kind = BTreeMap::<String, BTreeMap<String, i64>>::new();
        for control in &self.control_specs {
            *by_kind
                .entry(control.report_kind.clone())
                .or_default()
                .entry(control.result.clone())
                .or_default() += 1;
        }
        json!(by_kind)
    }
}

struct ControlSpec {
    report_kind: String,
    subject_type: String,
    subject_key: String,
    measure: String,
    period_start: Option<Date>,
    period_end: Option<Date>,
    currency_code: Option<String>,
    accounting_basis: Option<String>,
    expected_value: Option<Decimal>,
    actual_value: Option<Decimal>,
    expected_count: Option<i64>,
    actual_count: Option<i64>,
    canonical_hash: String,
    result: String,
    comparison: Value,
}

impl ControlSpec {
    #[allow(clippy::too_many_arguments)]
    fn compared(
        report_kind: &str,
        subject_type: &str,
        subject_key: String,
        measure: &str,
        period: (Option<Date>, Option<Date>),
        currency_code: Option<String>,
        expected_value: Option<Decimal>,
        actual_value: Option<Decimal>,
        expected_count: Option<i64>,
        actual_count: Option<i64>,
        detail: Value,
    ) -> Self {
        let value_delta = match (&expected_value, &actual_value) {
            (Some(expected), Some(actual)) => Some((actual.clone() - expected.clone()).round(MONEY_SCALE)),
            _ => None,
        };
        let count_delta = match (expected_count, actual_count) {
            (Some(expected), Some(actual)) => Some(actual - expected),
            _ => None,
        };
        let complete_values = matches!((&expected_value, &actual_value), (Some(_), Some(_)) | (None, None));
        let complete_counts = matches!((expected_count, actual_count), (Some(_), Some(_)) | (None, None));
        let result = if !complete_values || !complete_counts {
            "unresolved"
        } else if value_delta.as_ref().is_some_and(|delta| *delta != Decimal::from(0_i64))
            || count_delta.is_some_and(|delta| delta != 0)
        {
            "documented_difference"
        } else {
            "matched"
        };
        let comparison = json!({
            "report_kind": report_kind,
            "subject_type": subject_type,
            "subject_key": subject_key,
            "measure": measure,
            "period_start": period.0.map(|date| date.to_string()),
            "period_end": period.1.map(|date| date.to_string()),
            "currency_code": currency_code,
            "accounting_basis": "accrual",
            "tolerance_policy": {"policy": ZERO_TOLERANCE_POLICY, "scale": MONEY_SCALE},
            "result": result,
            "expected_value": expected_value.as_ref().map(decimal_string),
            "actual_value": actual_value.as_ref().map(decimal_string),
            "value_delta": value_delta.as_ref().map(decimal_string),
            "expected_count": expected_count,
            "actual_count": actual_count,
            "count_delta": count_delta,
            "detail": detail,
        });
        let canonical_hash = dependency_input_sha256(&comparison);
        Self {
            report_kind: report_kind.to_string(),
            subject_type: subject_type.to_string(),
            subject_key,
            measure: measure.to_string(),
            period_start: period.0,
            period_end: period.1,
            currency_code,
            accounting_basis: Some("accrual".to_string()),
            expected_value,
            actual_value,
            expected_count,
            actual_count,
            canonical_hash,
            result: result.to_string(),
            comparison,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn unresolved(
        report_kind: &str,
        subject_type: &str,
        subject_key: String,
        measure: &str,
        period: (Option<Date>, Option<Date>),
        currency_code: Option<String>,
        expected_value: Option<Decimal>,
        actual_value: Option<Decimal>,
        expected_count: Option<i64>,
        actual_count: Option<i64>,
        detail: Value,
    ) -> Self {
        let value_delta = match (&expected_value, &actual_value) {
            (Some(expected), Some(actual)) => Some((actual.clone() - expected.clone()).round(MONEY_SCALE)),
            _ => None,
        };
        let count_delta = match (expected_count, actual_count) {
            (Some(expected), Some(actual)) => Some(actual - expected),
            _ => None,
        };
        let comparison = json!({
            "report_kind": report_kind,
            "subject_type": subject_type,
            "subject_key": subject_key,
            "measure": measure,
            "period_start": period.0.map(|date| date.to_string()),
            "period_end": period.1.map(|date| date.to_string()),
            "currency_code": currency_code,
            "accounting_basis": "accrual",
            "tolerance_policy": {"policy": ZERO_TOLERANCE_POLICY, "scale": MONEY_SCALE},
            "result": "unresolved",
            "expected_value": expected_value.as_ref().map(decimal_string),
            "actual_value": actual_value.as_ref().map(decimal_string),
            "value_delta": value_delta.as_ref().map(decimal_string),
            "expected_count": expected_count,
            "actual_count": actual_count,
            "count_delta": count_delta,
            "detail": detail,
        });
        let canonical_hash = dependency_input_sha256(&comparison);
        Self {
            report_kind: report_kind.to_string(),
            subject_type: subject_type.to_string(),
            subject_key,
            measure: measure.to_string(),
            period_start: period.0,
            period_end: period.1,
            currency_code,
            accounting_basis: Some("accrual".to_string()),
            expected_value,
            actual_value,
            expected_count,
            actual_count,
            canonical_hash,
            result: "unresolved".to_string(),
            comparison,
        }
    }

    fn not_applicable(
        report_kind: &str,
        subject_type: &str,
        subject_key: String,
        measure: &str,
        period: (Option<Date>, Option<Date>),
        currency_code: Option<String>,
        detail: Value,
    ) -> Self {
        let comparison = json!({
            "report_kind": report_kind,
            "subject_type": subject_type,
            "subject_key": subject_key,
            "measure": measure,
            "period_start": period.0.map(|date| date.to_string()),
            "period_end": period.1.map(|date| date.to_string()),
            "currency_code": currency_code,
            "accounting_basis": "accrual",
            "tolerance_policy": {"policy": ZERO_TOLERANCE_POLICY, "scale": MONEY_SCALE},
            "result": "not_applicable",
            "detail": detail,
        });
        let canonical_hash = dependency_input_sha256(&comparison);
        Self {
            report_kind: report_kind.to_string(),
            subject_type: subject_type.to_string(),
            subject_key,
            measure: measure.to_string(),
            period_start: period.0,
            period_end: period.1,
            currency_code,
            accounting_basis: Some("accrual".to_string()),
            expected_value: None,
            actual_value: None,
            expected_count: None,
            actual_count: None,
            canonical_hash,
            result: "not_applicable".to_string(),
            comparison,
        }
    }

    fn canonical_json(&self) -> Value {
        self.comparison.clone()
    }
}

struct ExceptionSpec {
    severity: String,
    reason_code: String,
    status: String,
    owner_explanation: String,
    control_index: Option<usize>,
    object_identity_id: Option<Uuid>,
    migration_object_id: Option<Uuid>,
}

impl ExceptionSpec {
    fn critical(
        reason_code: &str,
        owner_explanation: impl Into<String>,
        control_index: Option<usize>,
        object_identity_id: Option<Uuid>,
        migration_object_id: Option<Uuid>,
    ) -> Self {
        Self {
            severity: "critical".to_string(),
            reason_code: reason_code.to_string(),
            status: "open".to_string(),
            owner_explanation: owner_explanation.into(),
            control_index,
            object_identity_id,
            migration_object_id,
        }
    }

    fn canonical_json(&self) -> Value {
        json!({
            "severity": self.severity,
            "reason_code": self.reason_code,
            "status": self.status,
            "owner_explanation": self.owner_explanation,
            "control_index": self.control_index,
            "object_identity_id": self.object_identity_id,
            "migration_object_id": self.migration_object_id,
        })
    }
}

fn decimal_string(value: &Decimal) -> String {
    value.round(MONEY_SCALE).normalized().to_string()
}

fn conflict(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

#[derive(db::FromRow, Clone)]
struct SourceObjectRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    source_object_type: String,
    presence_state: String,
    parse_status: String,
    normalization_status: String,
    disposition: String,
    exception_reason_code: Option<String>,
    canonical_payload_json: Value,
    object_dedupe_sha256: String,
}

impl SourceObjectRow {
    fn usable(&self) -> bool {
        self.presence_state == "present"
            && self.parse_status == "parsed"
            && self.normalization_status == "normalized"
            && !matches!(
                self.disposition.as_str(),
                "quarantined" | "unresolved" | "skipped_non_goal"
            )
    }

    fn source_line(&self) -> SourceLine {
        SourceLine {
            object_identity_id: self.object_identity_id,
            migration_object_id: self.migration_object_id,
            payload: self.canonical_payload_json.clone(),
            object_dedupe_sha256: self.object_dedupe_sha256.clone(),
            order: source_order(&self.canonical_payload_json),
        }
    }
}

async fn load_source_objects(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Vec<SourceObjectRow>> {
    db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                states.exception_reason_code,
                objects.canonical_payload_json,
                objects.object_dedupe_sha256
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await
}

async fn load_root_chain_source_objects(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<Vec<SourceObjectRow>> {
    db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                states.exception_reason_code,
                objects.canonical_payload_json,
                objects.object_dedupe_sha256
         FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         JOIN migration_batches object_batch
           ON object_batch.workspace_id = objects.workspace_id
          AND object_batch.id = objects.batch_id
         WHERE objects.workspace_id = {workspace_id}
           AND object_batch.root_batch_id = {root_batch_id}
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await
}

struct SourceGroup {
    group_key: String,
    opening_balance: bool,
    entry_date: Date,
    currency_code: String,
    exchange_rate: Option<Decimal>,
    state: PlannedState,
    reversed_evidence: Option<bool>,
    lines: Vec<SourceLine>,
}

fn journal_source_groups(batch: &BatchRow, rows: &[SourceObjectRow]) -> laravel::Result<Vec<SourceGroup>> {
    let journal_batch = batch.journal_batch_row();
    let mut journal_lines = Vec::new();
    let mut opening_lines = Vec::new();
    let mut malformed = Vec::new();
    let mut archived_journal_count = 0usize;
    for row in rows {
        let usable = row.usable();
        match row.source_object_type.as_str() {
            "journal_entry" if batch.migration_mode == "full_history" && usable => {
                journal_lines.push(row.source_line());
            }
            "opening_balance" if usable => opening_lines.push(row.source_line()),
            "journal_entry" if batch.migration_mode == "full_history" => {
                malformed.push(format!("journal_entry:{}", row.object_identity_id));
            }
            "journal_entry" => archived_journal_count += 1,
            "opening_balance" => malformed.push(format!("opening_balance:{}", row.object_identity_id)),
            _ => {}
        }
    }
    if batch.migration_mode == "full_history" && !malformed.is_empty() {
        return Err(unprocessable(format!(
            "full-history verification cannot be internally consistent while journal source objects are malformed or quarantined: {}",
            malformed.join(",")
        )));
    }
    if batch.migration_mode != "full_history" && malformed.iter().any(|value| value.starts_with("opening_balance:")) {
        return Err(unprocessable(
            "opening-balance verification cannot proceed while opening-balance source objects are malformed or quarantined",
        ));
    }
    if batch.migration_mode == "opening_balance_only" && archived_journal_count > 0 {
        return Err(unprocessable(
            "opening_balance_only mode cannot silently ignore journal-entry detail; use opening_balance_plus_archive for archived detail",
        ));
    }
    if batch.migration_mode == "full_history" && !opening_lines.is_empty() {
        return Err(unprocessable(
            "full-history verification cannot silently ignore separate opening-balance source objects",
        ));
    }

    match batch.migration_mode.as_str() {
        "full_history" => {
            if journal_lines.is_empty() {
                return Ok(Vec::new());
            }
            journal_lines.sort_by(|left, right| left.order.cmp(&right.order));
            let mut grouped: BTreeMap<String, Vec<SourceLine>> = BTreeMap::new();
            for line in journal_lines {
                let Some(group_key) = grouping_key(&line.payload)? else {
                    return Err(unprocessable(format!(
                        "normalized journal source object {} is missing its deterministic grouping key",
                        line.object_identity_id
                    )));
                };
                grouped.entry(group_key).or_default().push(line);
            }
            grouped
                .into_iter()
                .map(|(group_key, lines)| {
                    let entry_date = journal_history::group_date(&lines, &group_key)?;
                    let currency_code = journal_history::group_currency(&lines, &journal_batch, &group_key)?;
                    let exchange_rate = journal_history::group_exchange_rate(
                        &lines,
                        &currency_code,
                        &batch.functional_currency,
                        &group_key,
                    )?;
                    journal_history::validate_transaction_kind(&lines, &group_key)?;
                    let lifecycle = journal_history::group_state(&lines, &group_key)?;
                    validate_source_group_balance(&lines, &group_key)?;
                    Ok(SourceGroup {
                        group_key,
                        opening_balance: false,
                        entry_date,
                        currency_code,
                        exchange_rate,
                        state: lifecycle.state,
                        reversed_evidence: lifecycle.reversed_evidence,
                        lines,
                    })
                })
                .collect()
        }
        "opening_balance_plus_archive" | "opening_balance_only" => {
            if opening_lines.is_empty() {
                return Err(unprocessable(
                    "opening-balance verification requires at least one normalized opening-balance source row",
                ));
            }
            opening_lines.sort_by(|left, right| left.order.cmp(&right.order));
            for line in &opening_lines {
                if let Some(date_text) =
                    payload_text(&line.payload, &["date", "transaction_date", "txn_date", "as_of_date"])
                {
                    let date = crate::migration::file_import::parse_migration_date(&date_text)
                        .map_err(|_| unprocessable("opening-balance source row has an invalid as-of date"))?;
                    if date != batch.cutoff_date {
                        return Err(unprocessable(format!(
                            "opening-balance source row date {date} does not match the adjudicated cutoff {}",
                            batch.cutoff_date
                        )));
                    }
                }
            }
            let group_key = "opening-balances".to_string();
            let currency_code = journal_history::group_currency(&opening_lines, &journal_batch, &group_key)?;
            let exchange_rate = journal_history::group_exchange_rate(
                &opening_lines,
                &currency_code,
                &batch.functional_currency,
                &group_key,
            )?;
            validate_source_group_balance(&opening_lines, &group_key)?;
            Ok(vec![SourceGroup {
                group_key,
                opening_balance: true,
                entry_date: batch.cutoff_date,
                currency_code,
                exchange_rate,
                state: PlannedState::Normal,
                reversed_evidence: None,
                lines: opening_lines,
            }])
        }
        mode => Err(unprocessable(format!("unsupported migration mode {mode}"))),
    }
}

fn validate_source_group_balance(lines: &[SourceLine], group_key: &str) -> laravel::Result<()> {
    let zero = Decimal::from(0_i64);
    let mut debit_total = zero.clone();
    let mut credit_total = zero.clone();
    for line in lines {
        let debit = payload_text(&line.payload, &["debit"])
            .as_deref()
            .map(|value| exact_scale8_decimal(value, "debit"))
            .transpose()?
            .unwrap_or_else(|| zero.clone());
        let credit = payload_text(&line.payload, &["credit"])
            .as_deref()
            .map(|value| exact_scale8_decimal(value, "credit"))
            .transpose()?
            .unwrap_or_else(|| zero.clone());
        if debit < zero || credit < zero {
            return Err(unprocessable("migration journal line amounts cannot be negative"));
        }
        if (debit == zero && credit == zero) || (debit > zero && credit > zero) {
            return Err(unprocessable(
                "migration journal line must have exactly one positive debit or credit side",
            ));
        }
        debit_total = (&debit_total + &debit).round(MONEY_SCALE);
        credit_total = (&credit_total + &credit).round(MONEY_SCALE);
    }
    if debit_total <= zero || debit_total != credit_total {
        return Err(unprocessable(format!(
            "journal group {group_key} is not exactly balanced at scale 8"
        )));
    }
    Ok(())
}

fn unmigrated_census_included(row: &SourceObjectRow) -> bool {
    !row.usable() || row.source_object_type == "unsupported" || row.disposition == "lossy_journal_only"
}

async fn compute_pre_commit(workspace_id: Uuid, batch_id: Uuid, batch: &BatchRow) -> Computation {
    let mut control_specs = Vec::new();
    let mut exception_specs = Vec::new();
    let period = (Some(batch.cutoff_date), Some(batch.cutoff_date));
    let rows = match load_source_objects(workspace_id, batch_id).await {
        Ok(rows) => rows,
        Err(error) => {
            exception_specs.push(ExceptionSpec::critical(
                "verification_source_load_failed",
                format!("immutable source evidence could not be loaded: {error}"),
                None,
                None,
                None,
            ));
            Vec::new()
        }
    };

    let mut simulated_journal_controls = None;
    let preview_materialization = match load_preview_reference_resolver(workspace_id, batch).await {
        Ok(resolver) => build_expected_journals_with_resolver(workspace_id, batch, &rows, &resolver).await,
        Err(error) => Err(error),
    };
    match preview_materialization {
        Ok(expected) => {
            for journal in &expected {
                if let Err(error) = PeriodCloseService::assert_date_open(workspace_id, journal.entry_date).await {
                    exception_specs.push(ExceptionSpec::critical(
                        "journal_period_closed",
                        format!(
                            "journal group {} is dated {} inside a closed or unpostable period: {error}",
                            journal.group_key, journal.entry_date
                        ),
                        None,
                        None,
                        None,
                    ));
                }
            }
            let mut debit_total = Decimal::from(0_i64);
            let mut credit_total = Decimal::from(0_i64);
            let mut line_count = 0_i64;
            for journal in &expected {
                for line in &journal.lines {
                    debit_total = (&debit_total + &line.debit).round(MONEY_SCALE);
                    credit_total = (&credit_total + &line.credit).round(MONEY_SCALE);
                    line_count += 1;
                }
            }
            simulated_journal_controls = Some(json!({
                "journal_count": expected.len(),
                "line_count": line_count,
                "functional_debit_total": decimal_string(&debit_total),
                "functional_credit_total": decimal_string(&credit_total),
                "basis": "approved-mapping surrogate targets; exact target ownership is verified after reference-data application",
            }));
        }
        Err(error) => exception_specs.push(ExceptionSpec::critical(
            "journal_materialization_failed",
            format!("journal source evidence failed deterministic target-resolved pre-commit materialization: {error}"),
            None,
            None,
            None,
        )),
    }

    validate_precommit_mappings(workspace_id, batch, &rows, &mut exception_specs).await;
    validate_bank_source_shape(&rows, &mut exception_specs);

    for (report_kind, measure, label) in [
        ("trial_balance", "net_debit", "trial-balance comparison"),
        ("balance_sheet", "value", "balance-sheet comparison"),
        ("profit_and_loss", "value", "profit-and-loss comparison"),
        ("journal_count", "count", "journal count/sum comparison"),
        (
            "bank_transaction_count",
            "count",
            "bank transaction count/sum comparison",
        ),
        ("tax_summary", "tax_amount", "tax summary comparison"),
        (
            "reconciliation_summary",
            "ending_balance",
            "reconciliation summary comparison",
        ),
    ] {
        control_specs.push(ControlSpec::not_applicable(
            report_kind,
            "batch",
            "batch".to_string(),
            measure,
            period,
            Some(batch.functional_currency.clone()),
            json!({
                "reason": format!("{label} requires committed target evidence and is therefore not claimed by pre-commit validation"),
                "pre_commit_scope": "source completeness, approved exact mappings, deterministic target-resolved journal materialization, and period/currency policy",
                "simulated_journal_controls": if report_kind == "journal_count" {
                    simulated_journal_controls.clone().unwrap_or(Value::Null)
                } else {
                    Value::Null
                },
            }),
        ));
    }

    let mut counts = BTreeMap::<(String, String), i64>::new();
    for row in rows.iter().filter(|row| unmigrated_census_included(row)) {
        let reason = row
            .exception_reason_code
            .clone()
            .unwrap_or_else(|| row.disposition.clone());
        *counts.entry((row.source_object_type.clone(), reason)).or_default() += 1;
    }
    let mut unmigrated = Vec::new();
    for ((object_type, reason), count) in counts {
        unmigrated.push(json!({
            "source_object_type": object_type,
            "reason": reason,
            "count": count,
        }));
        control_specs.push(ControlSpec::not_applicable(
            "custom_control",
            "object_type",
            object_type,
            "object_count",
            period,
            Some(batch.functional_currency.clone()),
            json!({"reason": reason, "source_count": count, "pre_commit_census": true}),
        ));
    }

    Computation {
        control_specs,
        exception_specs,
        unmigrated_objects: json!(unmigrated),
    }
}

async fn validate_precommit_mappings(
    workspace_id: Uuid,
    batch: &BatchRow,
    rows: &[SourceObjectRow],
    exception_specs: &mut Vec<ExceptionSpec>,
) {
    for row in rows {
        let subject_types: Vec<&str> = match row.source_object_type.as_str() {
            "account" => {
                let mut subject_types = vec!["account"];
                if crate::migration::mapping_review::inferred_financial_account_kind(&row.canonical_payload_json)
                    .is_some()
                {
                    subject_types.push("financial_account");
                }
                subject_types
            }
            "customer" | "vendor" | "employee" => vec!["party"],
            "tax_code" => vec!["tax_code"],
            "class" | "location" => vec!["dimension"],
            _ => Vec::new(),
        };
        for subject_type in subject_types {
            if subject_type == "financial_account" && !row_usable_reference(row) {
                continue;
            }
            if !row_usable_reference(row) {
                continue;
            }
            let subject_key = row.object_identity_id.to_string();
            let approved = approved_mapping_exists(workspace_id, batch.root_batch_id, subject_type, &subject_key).await;
            match approved {
                Ok(true) => {}
                Ok(false) => exception_specs.push(ExceptionSpec::critical(
                    "mapping_not_approved",
                    format!(
                        "{} source object {} does not have an approved exact dependency-chain {} mapping",
                        row.source_object_type, row.object_identity_id, subject_type
                    ),
                    None,
                    Some(row.object_identity_id),
                    Some(row.migration_object_id),
                )),
                Err(error) => exception_specs.push(ExceptionSpec::critical(
                    "mapping_validation_failed",
                    format!("approved mapping evidence could not be validated: {error}"),
                    None,
                    Some(row.object_identity_id),
                    Some(row.migration_object_id),
                )),
            }
        }
        if matches!(row.disposition.as_str(), "quarantined" | "unresolved")
            && !matches!(row.source_object_type.as_str(), "unsupported")
        {
            exception_specs.push(ExceptionSpec::critical(
                "source_object_unresolved",
                format!(
                    "{} source object remains {} and cannot be silently omitted from migration completeness evidence",
                    row.source_object_type, row.disposition
                ),
                None,
                Some(row.object_identity_id),
                Some(row.migration_object_id),
            ));
        }
    }

    let mut currencies = BTreeSet::new();
    currencies.insert(batch.functional_currency.trim().to_ascii_uppercase());
    for row in rows {
        for currency in crate::migration::mapping_review::currency_fields(&row.canonical_payload_json) {
            currencies.insert(currency);
        }
    }
    for currency in currencies {
        let subject_key = format!("currency:{currency}");
        match approved_mapping_exists(workspace_id, batch.root_batch_id, "currency", &subject_key).await {
            Ok(true) => {}
            Ok(false) => exception_specs.push(ExceptionSpec::critical(
                "mapping_not_approved",
                format!("currency {currency} does not have an approved exact dependency-chain currency mapping"),
                None,
                None,
                None,
            )),
            Err(error) => exception_specs.push(ExceptionSpec::critical(
                "mapping_validation_failed",
                format!("currency mapping evidence could not be validated: {error}"),
                None,
                None,
                None,
            )),
        }
    }

    if batch.migration_mode != "full_history" {
        let subject_key = format!("opening_balance_policy:{}:{}", batch.migration_mode, batch.cutoff_date);
        match approved_mapping_exists(
            workspace_id,
            batch.root_batch_id,
            "opening_balance_policy",
            &subject_key,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => exception_specs.push(ExceptionSpec::critical(
                "opening_balance_policy_not_approved",
                "opening-balance migration mode lacks an approved exact opening-balance policy mapping",
                None,
                None,
                None,
            )),
            Err(error) => exception_specs.push(ExceptionSpec::critical(
                "mapping_validation_failed",
                format!("opening-balance policy evidence could not be validated: {error}"),
                None,
                None,
                None,
            )),
        }
    }
}

fn row_usable_reference(row: &SourceObjectRow) -> bool {
    row.presence_state == "present" && row.parse_status == "parsed" && row.normalization_status == "normalized"
}

async fn approved_mapping_exists(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<bool> {
    let approved: bool = db::query!(
        "SELECT EXISTS(
            SELECT 1
            FROM migration_mapping_states state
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

fn validate_bank_source_shape(rows: &[SourceObjectRow], exception_specs: &mut Vec<ExceptionSpec>) {
    for row in rows
        .iter()
        .filter(|row| row.source_object_type == "bank_transaction" && row.usable())
    {
        let missing = [
            [
                "date",
                "transaction_date",
                "txn_date",
                "posted_date",
                "posting_date",
                "value_date",
            ]
            .as_slice(),
            ["description", "memo", "details", "narration", "transaction_description"].as_slice(),
            ["amount"].as_slice(),
            ["direction"].as_slice(),
        ]
        .iter()
        .filter(|aliases| payload_text(&row.canonical_payload_json, aliases).is_none())
        .map(|aliases| aliases[0])
        .collect::<Vec<_>>();
        if !missing.is_empty() {
            exception_specs.push(ExceptionSpec::critical(
                "bank_source_missing_required_field",
                format!(
                    "bank transaction source object is missing required canonical fields: {}",
                    missing.join(",")
                ),
                None,
                Some(row.object_identity_id),
                Some(row.migration_object_id),
            ));
        }
    }
}

#[derive(Clone)]
struct ExpectedLine {
    object_identity_id: Uuid,
    account_id: Uuid,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    location_dimension_id: Option<Uuid>,
    canonical_location_key: Option<String>,
    description: Option<String>,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    debit: Decimal,
    credit: Decimal,
    source_order: (String, String, i64, i64),
    object_dedupe_sha256: String,
}

struct ExpectedJournal {
    group_key: String,
    opening_balance: bool,
    entry_date: Date,
    description: String,
    reference: Option<String>,
    currency_code: String,
    exchange_rate: Option<Decimal>,
    state: PlannedState,
    reversed_evidence: Option<bool>,
    lines: Vec<ExpectedLine>,
}

#[derive(db::FromRow, Clone)]
struct AccountInfoRow {
    id: Uuid,
    account_number: String,
    account_type: String,
    normal_balance: String,
}

#[derive(db::FromRow)]
struct PreviewMappingRow {
    subject_type: String,
    object_identity_id: Uuid,
    decision_type: String,
    decision_target_id: Option<Uuid>,
    source_object_type: String,
    canonical_payload_json: Value,
}

async fn load_preview_reference_resolver(workspace_id: Uuid, batch: &BatchRow) -> laravel::Result<ReferenceResolver> {
    let rows: Vec<PreviewMappingRow> = db::query!(
        "SELECT mapping.subject_type,
                mapping.subject_object_identity_id AS object_identity_id,
                decision.decision_type,
                decision.decision_target_id,
                objects.source_object_type,
                objects.canonical_payload_json
         FROM migration_mapping_states state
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
         JOIN migration_object_states object_state
           ON object_state.workspace_id = mapping.workspace_id
          AND object_state.object_identity_id = mapping.subject_object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = object_state.workspace_id
          AND objects.id = object_state.current_migration_object_id
         WHERE state.workspace_id = {workspace_id}
           AND state.root_batch_id = {batch.root_batch_id}
           AND state.status = 'approved'
           AND mapping.status = 'approved'
           AND state.current_dependency_input_sha256 = mapping.dependency_input_sha256
           AND mapping.subject_type IN ('account', 'party', 'tax_code', 'dimension')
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
         ORDER BY mapping.subject_type ASC, mapping.subject_key ASC"
    )
    .select_as()
    .await?;
    let mut seeds = Vec::with_capacity(rows.len());
    for row in rows {
        let target_type = match row.subject_type.as_str() {
            "account" => "account",
            "party" => "party",
            "tax_code" => "tax_code",
            "dimension" => "dimension",
            _ => continue,
        };
        let target_id = match row.decision_type.as_str() {
            "reuse_existing" => row.decision_target_id.ok_or_else(|| {
                unprocessable(format!(
                    "approved reuse-existing {} mapping for source object {} is missing its exact target id",
                    row.subject_type, row.object_identity_id
                ))
            })?,
            "create_new" => row.object_identity_id,
            decision => {
                return Err(unprocessable(format!(
                    "approved {} mapping has unsupported decision type {decision}",
                    row.subject_type
                )));
            }
        };
        seeds.push(ReferenceResolverSeed {
            target_type,
            target_id,
            target_hash_sha256: format!("preview-target:{target_type}:{target_id}"),
            source_object_type: row.source_object_type,
            canonical_payload_json: row.canonical_payload_json,
        });
    }
    ReferenceResolver::from_seeds(seeds)
}

#[derive(db::FromRow)]
struct OracleMappingRow {
    mapping_version: i32,
    subject_type: String,
    object_identity_id: Uuid,
    source_object_type: Option<String>,
    canonical_payload_json: Option<Value>,
    decision_id: Uuid,
    decision_sha256: String,
    decision_dependency_input_sha256: String,
    decision_type: String,
    decision_target_type: Option<String>,
    decision_target_id: Option<Uuid>,
    target_diff_json: Value,
}

#[derive(Clone, PartialEq)]
struct OracleTarget {
    target_id: Uuid,
    mapping_version: i32,
    decision_id: Uuid,
    decision_type: String,
    decision_sha256: String,
    decision_dependency_input_sha256: String,
}

struct OracleFinancialCandidate {
    financial_account_id: Uuid,
    ledger_account_id: Option<Uuid>,
    currency_code: Option<String>,
    keys: BTreeSet<String>,
}

struct VerificationOracle {
    resolver: ReferenceResolver,
    targets: BTreeMap<(Uuid, String), OracleTarget>,
    financial_candidates: Vec<OracleFinancialCandidate>,
    problems: Vec<String>,
}

fn record_oracle_target(
    targets: &mut BTreeMap<(Uuid, String), OracleTarget>,
    problems: &mut Vec<String>,
    row: &OracleMappingRow,
    target_id: Uuid,
) -> bool {
    let key = (row.object_identity_id, row.subject_type.clone());
    let candidate = OracleTarget {
        target_id,
        mapping_version: row.mapping_version,
        decision_id: row.decision_id,
        decision_type: row.decision_type.clone(),
        decision_sha256: row.decision_sha256.clone(),
        decision_dependency_input_sha256: row.decision_dependency_input_sha256.clone(),
    };
    match targets.entry(key) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(candidate);
            true
        }
        std::collections::btree_map::Entry::Occupied(entry) => {
            if entry.get() != &candidate {
                problems.push(format!(
                    "approved {} mapping evidence for source object {} contains conflicting immutable target decisions",
                    row.subject_type, row.object_identity_id
                ));
            }
            false
        }
    }
}

async fn load_verification_oracle(workspace_id: Uuid, batch: &BatchRow) -> laravel::Result<VerificationOracle> {
    let rows: Vec<OracleMappingRow> = db::query!(
        "SELECT mapping.mapping_version,
                mapping.subject_type,
                mapping.subject_object_identity_id AS object_identity_id,
                objects.source_object_type,
                objects.canonical_payload_json,
                decision.id AS decision_id,
                decision.decision_sha256,
                decision.dependency_input_sha256 AS decision_dependency_input_sha256,
                decision.decision_type,
                decision.decision_target_type,
                decision.decision_target_id,
                decision.target_diff_json
         FROM migration_mapping_states state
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
         LEFT JOIN migration_objects objects
           ON objects.workspace_id = mapping.workspace_id
          AND objects.id = NULLIF(mapping.source_display_metadata ->> 'migration_object_id', '')::uuid
         WHERE state.workspace_id = {workspace_id}
           AND state.root_batch_id = {batch.root_batch_id}
           AND state.status = 'approved'
           AND mapping.status = 'approved'
           AND state.current_dependency_input_sha256 = mapping.dependency_input_sha256
           AND mapping.subject_type IN ('account', 'party', 'tax_code', 'dimension', 'financial_account')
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
         ORDER BY CASE WHEN mapping.subject_type = 'account' THEN 0
                     WHEN mapping.subject_type = 'financial_account' THEN 2
                     ELSE 1 END,
                  mapping.subject_type ASC,
                  mapping.subject_key ASC"
    )
    .select_as()
    .await?;

    let mut problems = Vec::new();
    let mut targets = BTreeMap::<(Uuid, String), OracleTarget>::new();
    let mut account_targets = BTreeMap::<Uuid, Uuid>::new();
    let mut seeds = Vec::new();
    for row in rows.iter().filter(|row| row.subject_type != "financial_account") {
        let attrs = oracle_source_attributes(row);
        let Some(canonical_payload_json) = row.canonical_payload_json.clone() else {
            problems.push(format!(
                "approved {} mapping for source object {} cannot load the immutable object payload version named by its mapping evidence",
                row.subject_type, row.object_identity_id
            ));
            continue;
        };
        let Some(source_object_type) = row.source_object_type.clone() else {
            problems.push(format!(
                "approved {} mapping for source object {} has missing immutable source-object type evidence",
                row.subject_type, row.object_identity_id
            ));
            continue;
        };
        let target_type = match row.subject_type.as_str() {
            "account" => "account",
            "party" => "party",
            "tax_code" => "tax_code",
            "dimension" => "dimension",
            other => {
                problems.push(format!("unsupported oracle reference target type {other}"));
                continue;
            }
        };
        let target_id = match oracle_target_id(workspace_id, row, &attrs).await {
            Ok(Some(target_id)) => target_id,
            Ok(None) => {
                problems.push(format!(
                    "approved {} create_new target for source object {} cannot be independently resolved from immutable target evidence",
                    row.subject_type, row.object_identity_id
                ));
                continue;
            }
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };
        if row.decision_type == "reuse_existing" && row.decision_target_type.as_deref() != Some(target_type) {
            problems.push(format!(
                "approved {} reuse decision for source object {} has inconsistent immutable target-type evidence",
                row.subject_type, row.object_identity_id
            ));
            continue;
        }
        if row.decision_type == "create_new" {
            problems.extend(
                validate_oracle_created_target_attributes(workspace_id, batch, row, &attrs, target_id, None).await,
            );
        } else {
            problems.extend(validate_oracle_reuse_target_snapshot(workspace_id, row, target_id).await);
        }
        if row.subject_type == "account" {
            account_targets.insert(row.object_identity_id, target_id);
        }
        if record_oracle_target(&mut targets, &mut problems, row, target_id) {
            seeds.push(ReferenceResolverSeed {
                target_type,
                target_id,
                target_hash_sha256: format!("oracle-target:{target_type}:{target_id}"),
                source_object_type,
                canonical_payload_json,
            });
        }
    }

    let mut financial_candidates: Vec<OracleFinancialCandidate> = Vec::new();
    for row in rows.iter().filter(|row| row.subject_type == "financial_account") {
        let attrs = oracle_source_attributes(row);
        let Some(canonical_payload_json) = row.canonical_payload_json.clone() else {
            problems.push(format!(
                "approved financial-account mapping for source object {} cannot load the immutable object payload version named by its mapping evidence",
                row.object_identity_id
            ));
            continue;
        };
        let mut create_ledger_account_id = None;
        let target_id = if row.decision_type == "reuse_existing" {
            match row.decision_target_id {
                Some(target_id) => target_id,
                None => {
                    problems.push(format!(
                        "approved financial-account reuse decision for source object {} is missing its immutable target id",
                        row.object_identity_id
                    ));
                    continue;
                }
            }
        } else {
            let Some(ledger_account_id) = account_targets.get(&row.object_identity_id).copied() else {
                problems.push(format!(
                    "approved financial-account create_new target for source object {} cannot resolve its same-object ledger account oracle",
                    row.object_identity_id
                ));
                continue;
            };
            create_ledger_account_id = Some(ledger_account_id);
            match oracle_lookup_created_financial_account(workspace_id, ledger_account_id).await {
                Ok(Some(target_id)) => target_id,
                Ok(None) => {
                    problems.push(format!(
                        "approved financial-account create_new target for source object {} cannot be independently resolved through its immutable ledger-account key",
                        row.object_identity_id
                    ));
                    continue;
                }
                Err(problem) => {
                    problems.push(problem);
                    continue;
                }
            }
        };
        if row.decision_type == "create_new" {
            problems.extend(
                validate_oracle_created_target_attributes(
                    workspace_id,
                    batch,
                    row,
                    &attrs,
                    target_id,
                    create_ledger_account_id,
                )
                .await,
            );
        } else {
            problems.extend(validate_oracle_reuse_target_snapshot(workspace_id, row, target_id).await);
        }
        record_oracle_target(&mut targets, &mut problems, row, target_id);
        let keys = oracle_financial_candidate_keys(row, &attrs, &canonical_payload_json);
        let snapshot_details = match load_reference_target_snapshot_for_read(
            workspace_id,
            "financial_account",
            target_id,
        )
        .await
        {
            Ok(Some((snapshot, _))) => {
                let ledger_account_id = snapshot["account_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
                let currency_code = snapshot["currency_code"].as_str().map(str::to_string);
                (ledger_account_id, currency_code)
            }
            Ok(None) => {
                problems.push(format!(
                    "approved financial-account target {target_id} cannot be loaded for exact bank-effect verification"
                ));
                (None, None)
            }
            Err(error) => {
                problems.push(format!(
                    "approved financial-account target {target_id} snapshot could not be loaded for exact bank-effect verification: {error}"
                ));
                (None, None)
            }
        };
        if let Some(existing) = financial_candidates
            .iter_mut()
            .find(|candidate| candidate.financial_account_id == target_id)
        {
            existing.keys.extend(keys);
            if existing.ledger_account_id != snapshot_details.0 || existing.currency_code != snapshot_details.1 {
                problems.push(format!(
                    "approved financial-account target {target_id} has conflicting live ledger/currency evidence across oracle candidates"
                ));
            }
        } else {
            financial_candidates.push(OracleFinancialCandidate {
                financial_account_id: target_id,
                ledger_account_id: snapshot_details.0,
                currency_code: snapshot_details.1,
                keys,
            });
        }
    }

    let resolver = match ReferenceResolver::from_seeds(seeds) {
        Ok(resolver) => resolver,
        Err(error) => {
            problems.push(format!(
                "independent immutable mapping evidence cannot be converted into a deterministic reference oracle: {error}"
            ));
            ReferenceResolver::from_seeds(Vec::new())?
        }
    };
    Ok(VerificationOracle {
        resolver,
        targets,
        financial_candidates,
        problems,
    })
}

fn oracle_source_attributes(row: &OracleMappingRow) -> Value {
    row.target_diff_json["source_attributes"].clone()
}

fn oracle_attr_text(attrs: &Value, key: &str) -> Option<String> {
    attrs[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn oracle_required_attr(attrs: &Value, key: &str, subject_type: &str) -> Result<String, String> {
    attrs[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            format!("approved {subject_type} create_new target evidence is missing immutable attribute {key}")
        })
}

fn unique_oracle_lookup(rows: Vec<(Uuid,)>, description: String) -> Result<Option<Uuid>, String> {
    let mut ids = rows.into_iter().map(|row| row.0).collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    match ids.len() {
        0 => Ok(None),
        1 => Ok(Some(ids[0])),
        _ => Err(format!(
            "approved create_new target evidence is ambiguous for {description}: multiple live targets match the immutable natural key"
        )),
    }
}

async fn oracle_target_id(workspace_id: Uuid, row: &OracleMappingRow, attrs: &Value) -> Result<Option<Uuid>, String> {
    if row.decision_type == "reuse_existing" {
        return row.decision_target_id.map(Some).ok_or_else(|| {
            format!(
                "approved {} reuse decision for source object {} is missing its immutable target id",
                row.subject_type, row.object_identity_id
            )
        });
    }
    let subject_type = row.subject_type.as_str();
    let description = format!("{} source object {}", subject_type, row.object_identity_id);
    let result = match subject_type {
        "account" => {
            let account_number = oracle_required_attr(attrs, "account_number", subject_type)?;
            db::query!(
                "SELECT id FROM accounts
                 WHERE workspace_id = {workspace_id} AND account_number = {account_number}
                 ORDER BY id ASC"
            )
            .select_as::<(Uuid,)>()
            .await
        }
        "party" => {
            let party_type = oracle_required_attr(attrs, "party_type", subject_type)?;
            let name = oracle_required_attr(attrs, "name", subject_type)?;
            let tax_id = oracle_attr_text(attrs, "tax_id");
            let email = oracle_attr_text(attrs, "email");
            let phone = oracle_attr_text(attrs, "phone");
            db::query!(
                "SELECT id FROM parties
                 WHERE workspace_id = {workspace_id}
                   AND party_type = {party_type}
                   AND name = {name}
                   AND tax_id IS NOT DISTINCT FROM {tax_id}
                   AND email IS NOT DISTINCT FROM {email}
                   AND phone IS NOT DISTINCT FROM {phone}
                 ORDER BY id ASC"
            )
            .select_as::<(Uuid,)>()
            .await
        }
        "tax_code" => {
            let code = oracle_required_attr(attrs, "code", subject_type)?;
            db::query!(
                "SELECT id FROM tax_codes
                 WHERE workspace_id = {workspace_id} AND code = {code}
                 ORDER BY id ASC"
            )
            .select_as::<(Uuid,)>()
            .await
        }
        "dimension" => {
            let dimension_type = oracle_required_attr(attrs, "dimension_type", subject_type)?;
            let code = oracle_required_attr(attrs, "code", subject_type)?;
            db::query!(
                "SELECT id FROM dimensions
                 WHERE workspace_id = {workspace_id}
                   AND dimension_type = {dimension_type}
                   AND code = {code}
                 ORDER BY id ASC"
            )
            .select_as::<(Uuid,)>()
            .await
        }
        other => {
            return Err(format!("unsupported oracle create_new target type {other}"));
        }
    };
    let rows = result.map_err(|error| format!("independent {description} oracle target lookup failed: {error}"))?;
    unique_oracle_lookup(rows, description)
}

async fn oracle_lookup_created_financial_account(
    workspace_id: Uuid,
    ledger_account_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let rows = db::query!(
        "SELECT id FROM financial_accounts
         WHERE workspace_id = {workspace_id} AND account_id = {ledger_account_id}
         ORDER BY id ASC"
    )
    .select_as::<(Uuid,)>()
    .await
    .map_err(|error| format!("independent financial-account oracle lookup failed: {error}"))?;
    unique_oracle_lookup(
        rows,
        format!("financial account for ledger account {ledger_account_id}"),
    )
}

fn oracle_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn oracle_decimal_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .and_then(|raw| raw.parse::<Decimal>().ok())
        .map(|decimal| decimal.normalized().to_string())
}

fn expect_snapshot_value(mismatches: &mut Vec<String>, attrs: &Value, snapshot: &Value, key: &str) {
    let expected = if matches!(
        key,
        "subtype"
            | "email"
            | "tax_id"
            | "phone"
            | "atc_code"
            | "vat_classification"
            | "effective_to"
            | "account_mask"
            | "institution_name"
    ) {
        oracle_attr_text(attrs, key)
    } else {
        oracle_text(&attrs[key])
    };
    let actual = oracle_text(&snapshot[key]);
    if expected != actual {
        mismatches.push(format!("{key} expected {expected:?} but live target has {actual:?}"));
    }
}

fn expect_snapshot_decimal(mismatches: &mut Vec<String>, attrs: &Value, snapshot: &Value, key: &str) {
    let expected = oracle_decimal_text(&attrs[key]);
    let actual = oracle_decimal_text(&snapshot[key]);
    if expected != actual {
        mismatches.push(format!("{key} expected {expected:?} but live target has {actual:?}"));
    }
}

async fn validate_oracle_reuse_target_snapshot(
    workspace_id: Uuid,
    row: &OracleMappingRow,
    target_id: Uuid,
) -> Vec<String> {
    let snapshot_result =
        match load_reference_target_snapshot_for_read(workspace_id, &row.subject_type, target_id).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                return vec![format!(
                    "approved {} reuse target snapshot for source object {} could not be independently loaded: {error}",
                    row.subject_type, row.object_identity_id
                )];
            }
        };
    let Some((snapshot, active)) = snapshot_result else {
        return vec![format!(
            "approved {} reuse target {} for source object {} is missing",
            row.subject_type, target_id, row.object_identity_id
        )];
    };
    let immutable = &row.target_diff_json["target"];
    if !active || snapshot != *immutable {
        return vec![format!(
            "approved {} reuse target {} for source object {} no longer matches its immutable approved target snapshot",
            row.subject_type, target_id, row.object_identity_id
        )];
    }
    Vec::new()
}

async fn validate_oracle_created_target_attributes(
    workspace_id: Uuid,
    batch: &BatchRow,
    row: &OracleMappingRow,
    attrs: &Value,
    target_id: Uuid,
    ledger_account_id: Option<Uuid>,
) -> Vec<String> {
    let snapshot_result = match load_reference_target_snapshot_for_read(workspace_id, &row.subject_type, target_id)
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return vec![format!(
                "approved {} create_new target attributes for source object {} could not be independently loaded: {error}",
                row.subject_type, row.object_identity_id
            )];
        }
    };
    let Some((snapshot, _active)) = snapshot_result else {
        return vec![format!(
            "approved {} create_new oracle target {} for source object {} is missing",
            row.subject_type, target_id, row.object_identity_id
        )];
    };
    let mut mismatches = Vec::new();
    match row.subject_type.as_str() {
        "account" => {
            for key in ["account_number", "account_type", "name", "subtype"] {
                expect_snapshot_value(&mut mismatches, attrs, &snapshot, key);
            }
            let expected_currency = oracle_attr_text(attrs, "currency_code")
                .unwrap_or_else(|| batch.functional_currency.trim().to_ascii_uppercase());
            if oracle_text(&snapshot["currency_code"]) != Some(expected_currency.clone()) {
                mismatches.push(format!(
                    "currency_code expected {expected_currency:?} but live target has {:?}",
                    oracle_text(&snapshot["currency_code"])
                ));
            }
        }
        "party" => {
            for key in ["email", "name", "party_type", "phone", "tax_id"] {
                expect_snapshot_value(&mut mismatches, attrs, &snapshot, key);
            }
        }
        "tax_code" => {
            for key in [
                "atc_code",
                "code",
                "effective_from",
                "effective_to",
                "name",
                "tax_type",
                "vat_classification",
            ] {
                expect_snapshot_value(&mut mismatches, attrs, &snapshot, key);
            }
            expect_snapshot_decimal(&mut mismatches, attrs, &snapshot, "rate");
        }
        "dimension" => {
            for key in ["code", "dimension_type", "name"] {
                expect_snapshot_value(&mut mismatches, attrs, &snapshot, key);
            }
        }
        "financial_account" => {
            for key in ["account_kind", "account_mask", "institution_name", "name"] {
                expect_snapshot_value(&mut mismatches, attrs, &snapshot, key);
            }
            let expected_currency = oracle_attr_text(attrs, "currency_code")
                .unwrap_or_else(|| batch.functional_currency.trim().to_ascii_uppercase());
            if oracle_text(&snapshot["currency_code"]) != Some(expected_currency.clone()) {
                mismatches.push(format!(
                    "currency_code expected {expected_currency:?} but live target has {:?}",
                    oracle_text(&snapshot["currency_code"])
                ));
            }
            if let Some(expected_ledger_account_id) = ledger_account_id {
                let actual = snapshot["account_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
                if actual != Some(expected_ledger_account_id) {
                    mismatches.push(format!(
                        "account_id expected {expected_ledger_account_id} but live target has {actual:?}"
                    ));
                }
            }
            let expected_ledger_key =
                oracle_attr_text(attrs, "ledger_account_key").map(|value| canonical_mapping_text(&value));
            let actual_ledger_key =
                oracle_text(&snapshot["ledger_account_key"]).map(|value| canonical_mapping_text(&value));
            if expected_ledger_key != actual_ledger_key {
                mismatches.push("ledger_account_key does not match immutable approved evidence".to_string());
            }
        }
        _ => {}
    }
    if mismatches.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "approved {} create_new target {} for source object {} does not match immutable approved target attributes: {}",
            row.subject_type,
            target_id,
            row.object_identity_id,
            mismatches.join("; ")
        )]
    }
}

fn oracle_financial_candidate_keys(
    row: &OracleMappingRow,
    attrs: &Value,
    canonical_payload_json: &Value,
) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for key in ["ledger_account_key", "name", "account_mask"] {
        if let Some(value) = oracle_attr_text(attrs, key) {
            let canonical = canonical_mapping_text(&value);
            if !canonical.is_empty() {
                keys.insert(canonical);
            }
        }
    }
    if row.decision_type == "reuse_existing" {
        for key in ["name", "account_mask"] {
            if let Some(value) = row.target_diff_json["target"][key].as_str() {
                let canonical = canonical_mapping_text(value);
                if !canonical.is_empty() {
                    keys.insert(canonical);
                }
            }
        }
    }
    for value in payload_text_values(
        canonical_payload_json,
        &[
            "name",
            "account",
            "account_name",
            "account_number",
            "account_no",
            "number",
            "num",
            "acctnum",
            "ledger_account_key",
            "ledger_account_number",
            "account_mask",
            "mask",
            "account_number_last4",
            "last4",
        ],
    ) {
        let canonical = canonical_mapping_text(&value);
        if !canonical.is_empty() {
            keys.insert(canonical);
        }
    }
    keys
}

fn expected_group_description(group: &SourceGroup) -> String {
    if group.opening_balance {
        return format!("QuickBooks migration opening balances as of {}", group.entry_date);
    }
    group
        .lines
        .iter()
        .find_map(|line| payload_text(&line.payload, &["memo", "description", "narration"]))
        .unwrap_or_else(|| format!("QuickBooks migration journal {}", group.group_key))
}

fn expected_group_reference(group: &SourceGroup) -> laravel::Result<Option<String>> {
    if group.opening_balance {
        return Ok(Some(format!("QB-OPENING-{}", group.entry_date)));
    }
    let mut reference_evidence = BTreeSet::new();
    for line in &group.lines {
        if let Some(reference) = payload_text(&line.payload, &["reference"]) {
            reference_evidence.insert(reference);
        }
    }
    if reference_evidence.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {} contains conflicting reference evidence",
            group.group_key
        )));
    }
    Ok(reference_evidence.into_iter().next().or_else(|| {
        group
            .lines
            .iter()
            .find_map(|line| payload_text(&line.payload, &["num", "journal_number", "journal_entry_number"]))
            .or_else(|| Some(group.group_key.clone()))
    }))
}

async fn build_expected_journals(
    workspace_id: Uuid,
    batch: &BatchRow,
    rows: &[SourceObjectRow],
    oracle: &VerificationOracle,
) -> laravel::Result<Vec<ExpectedJournal>> {
    build_expected_journals_with_resolver(workspace_id, batch, rows, &oracle.resolver).await
}

async fn build_expected_journals_with_resolver(
    workspace_id: Uuid,
    batch: &BatchRow,
    rows: &[SourceObjectRow],
    resolver: &ReferenceResolver,
) -> laravel::Result<Vec<ExpectedJournal>> {
    let groups = journal_source_groups(batch, rows)?;
    let mut expected = Vec::with_capacity(groups.len());
    for group in groups {
        let mut lines = Vec::with_capacity(group.lines.len());
        for source in &group.lines {
            lines.push(expected_line(source, resolver)?);
        }
        canonicalize_expected_lines(&mut lines);
        convert_expected_group(
            &mut lines,
            &group.currency_code,
            group.exchange_rate.as_ref(),
            &batch.functional_currency,
            workspace_id,
            resolver,
        )
        .await?;
        validate_functional_group_balance(&lines, &group.group_key)?;
        let description = expected_group_description(&group);
        let reference = expected_group_reference(&group)?;
        expected.push(ExpectedJournal {
            group_key: group.group_key,
            opening_balance: group.opening_balance,
            entry_date: group.entry_date,
            description,
            reference,
            currency_code: group.currency_code,
            exchange_rate: group.exchange_rate,
            state: group.state,
            reversed_evidence: group.reversed_evidence,
            lines,
        });
    }
    validate_expected_reversal_relationships(&expected)?;
    apply_reversal_inverse_semantics(&mut expected)?;
    Ok(expected)
}

fn expected_line(source: &SourceLine, resolver: &ReferenceResolver) -> laravel::Result<ExpectedLine> {
    let zero = Decimal::from(0_i64);
    let debit = payload_text(&source.payload, &["debit"])
        .as_deref()
        .map(|value| exact_scale8_decimal(value, "debit"))
        .transpose()?
        .unwrap_or_else(|| zero.clone());
    let credit = payload_text(&source.payload, &["credit"])
        .as_deref()
        .map(|value| exact_scale8_decimal(value, "credit"))
        .transpose()?
        .unwrap_or_else(|| zero.clone());
    let account = resolver.resolve_account(&source.payload)?.ok_or_else(|| {
        unprocessable(format!(
            "journal source object {} has no uniquely mapped account target",
            source.object_identity_id
        ))
    })?;
    let party = resolver.resolve_party(&source.payload)?;
    let tax_code = resolver.resolve_tax_code(&source.payload)?;
    let (dimension, location_dimension) = resolver.resolve_dimensions(&source.payload)?;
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
    Ok(ExpectedLine {
        object_identity_id: source.object_identity_id,
        account_id: account.target_id,
        party_id: party.as_ref().map(|reference| reference.target_id),
        tax_code_id: tax_code.as_ref().map(|reference| reference.target_id),
        dimension_id: dimension.as_ref().map(|reference| reference.target_id),
        location_dimension_id: location_dimension.as_ref().map(|reference| reference.target_id),
        canonical_location_key,
        description: payload_text(
            &source.payload,
            &["line_memo", "line_description", "memo", "description"],
        ),
        foreign_debit: debit.round(MONEY_SCALE),
        foreign_credit: credit.round(MONEY_SCALE),
        debit: zero.clone(),
        credit: zero,
        source_order: source.order.clone(),
        object_dedupe_sha256: source.object_dedupe_sha256.clone(),
    })
}

fn canonicalize_expected_lines(lines: &mut [ExpectedLine]) {
    lines.sort_by(|left, right| {
        left.canonical_location_key
            .cmp(&right.canonical_location_key)
            .then_with(|| left.source_order.0.cmp(&right.source_order.0))
            .then_with(|| left.source_order.1.cmp(&right.source_order.1))
            .then_with(|| left.object_dedupe_sha256.cmp(&right.object_dedupe_sha256))
    });
}

async fn convert_expected_group(
    lines: &mut [ExpectedLine],
    currency_code: &str,
    explicit_rate: Option<&Decimal>,
    functional_currency: &str,
    workspace_id: Uuid,
    resolver: &ReferenceResolver,
) -> laravel::Result<()> {
    let zero = Decimal::from(0_i64);
    let one = Decimal::from(1_i64);
    let rate = if currency_code == functional_currency {
        one
    } else {
        explicit_rate.cloned().ok_or_else(|| {
            unprocessable("foreign-currency journal group requires explicit scale-8 exchange-rate evidence")
        })?
    };
    let account_ids = lines.iter().map(|line| line.account_id).collect::<BTreeSet<_>>();
    let mut account_numbers = std::collections::HashMap::new();
    for account_id in account_ids {
        let account_number: Option<String> =
            db::query!("SELECT account_number FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}")
                .scalar()
                .await?;
        let account_number = match account_number {
            Some(account_number) => account_number,
            None => resolver
                .immutable_account_number(account_id)?
                .ok_or_else(|| unprocessable("expected journal account target is missing during verification"))?,
        };
        account_numbers.insert(account_id, account_number);
    }

    let mut foreign_debits_total = zero.clone();
    let mut foreign_credits_total = zero.clone();
    for line in lines.iter_mut() {
        foreign_debits_total = (&foreign_debits_total + &line.foreign_debit).round(MONEY_SCALE);
        foreign_credits_total = (&foreign_credits_total + &line.foreign_credit).round(MONEY_SCALE);
        if currency_code == functional_currency {
            line.debit = line.foreign_debit.clone();
            line.credit = line.foreign_credit.clone();
        } else {
            line.debit = (&line.foreign_debit * &rate).round(MONEY_SCALE);
            line.credit = (&line.foreign_credit * &rate).round(MONEY_SCALE);
        }
    }
    if currency_code != functional_currency && foreign_debits_total == foreign_credits_total {
        allocate_expected_fx_residual(lines, &account_numbers);
    }
    Ok(())
}

fn compare_expected_residual_identity(
    left: &ExpectedLine,
    right: &ExpectedLine,
    account_numbers: &std::collections::HashMap<Uuid, String>,
) -> std::cmp::Ordering {
    account_numbers
        .get(&left.account_id)
        .map(String::as_str)
        .unwrap_or("")
        .cmp(account_numbers.get(&right.account_id).map(String::as_str).unwrap_or(""))
        .then_with(|| left.account_id.cmp(&right.account_id))
        .then_with(|| left.foreign_debit.cmp(&right.foreign_debit))
        .then_with(|| left.foreign_credit.cmp(&right.foreign_credit))
        .then_with(|| left.party_id.cmp(&right.party_id))
        .then_with(|| left.tax_code_id.cmp(&right.tax_code_id))
        .then_with(|| left.dimension_id.cmp(&right.dimension_id))
        .then_with(|| left.description.cmp(&right.description))
}

fn allocate_expected_fx_residual(
    lines: &mut [ExpectedLine],
    account_numbers: &std::collections::HashMap<Uuid, String>,
) {
    let zero = Decimal::from(0_i64);
    let mut sum_d = zero.clone();
    let mut sum_c = zero.clone();
    for line in lines.iter() {
        sum_d = (&sum_d + &line.debit).round(MONEY_SCALE);
        sum_c = (&sum_c + &line.credit).round(MONEY_SCALE);
    }
    if sum_d == sum_c {
        return;
    }
    if sum_d > sum_c {
        let diff = (&sum_d - &sum_c).round(MONEY_SCALE);
        if let Some(target) = lines.iter_mut().filter(|line| line.credit > zero).max_by(|a, b| {
            a.credit
                .cmp(&b.credit)
                .then_with(|| compare_expected_residual_identity(a, b, account_numbers).reverse())
        }) {
            target.credit = (&target.credit + &diff).round(MONEY_SCALE);
        }
    } else {
        let diff = (&sum_c - &sum_d).round(MONEY_SCALE);
        if let Some(target) = lines.iter_mut().filter(|line| line.debit > zero).max_by(|a, b| {
            a.debit
                .cmp(&b.debit)
                .then_with(|| compare_expected_residual_identity(a, b, account_numbers).reverse())
        }) {
            target.debit = (&target.debit + &diff).round(MONEY_SCALE);
        }
    }
}

fn validate_functional_group_balance(lines: &[ExpectedLine], group_key: &str) -> laravel::Result<()> {
    let zero = Decimal::from(0_i64);
    let mut debit = zero.clone();
    let mut credit = zero.clone();
    for line in lines {
        debit = (&debit + &line.debit).round(MONEY_SCALE);
        credit = (&credit + &line.credit).round(MONEY_SCALE);
    }
    if debit <= zero || debit != credit {
        return Err(unprocessable(format!(
            "journal group {group_key} does not balance in functional currency at exact scale 8"
        )));
    }
    Ok(())
}

fn reversal_match_key(line: &ExpectedLine) -> String {
    dependency_input_sha256(&json!({
        "account_id": line.account_id,
        "foreign_debit": decimal_string(&line.foreign_debit),
        "foreign_credit": decimal_string(&line.foreign_credit),
        "party_id": line.party_id,
        "tax_code_id": line.tax_code_id,
        "dimension_id": line.dimension_id,
        "location_dimension_id": line.location_dimension_id,
        "description": line.description,
    }))
}

fn validate_expected_reversal_relationships(expected: &[ExpectedJournal]) -> laravel::Result<()> {
    let indexes = expected
        .iter()
        .enumerate()
        .map(|(index, journal)| (journal.group_key.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut original_has_reversal = BTreeSet::new();
    for journal in expected {
        let PlannedState::Reversal(target) = &journal.state else {
            continue;
        };
        let Some(target_index) = indexes.get(target).copied() else {
            return Err(unprocessable(format!(
                "reversal journal group {} references missing source journal group {target}",
                journal.group_key
            )));
        };
        let original = &expected[target_index];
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
        let mut original_signatures = original.lines.iter().map(reversal_match_key).collect::<Vec<_>>();
        let mut reversal_signatures = journal
            .lines
            .iter()
            .map(reversal_inverse_lookup_key)
            .collect::<Vec<_>>();
        original_signatures.sort();
        reversal_signatures.sort();
        if original_signatures != reversal_signatures {
            return Err(unprocessable(format!(
                "reversal journal group {} is not the exact scale-8 inverse of its explicit source journal",
                journal.group_key
            )));
        }
        original_has_reversal.insert(target.clone());
    }
    for journal in expected {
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
    Ok(())
}

fn reversal_inverse_lookup_key(line: &ExpectedLine) -> String {
    dependency_input_sha256(&json!({
        "account_id": line.account_id,
        "foreign_debit": decimal_string(&line.foreign_credit),
        "foreign_credit": decimal_string(&line.foreign_debit),
        "party_id": line.party_id,
        "tax_code_id": line.tax_code_id,
        "dimension_id": line.dimension_id,
        "location_dimension_id": line.location_dimension_id,
        "description": line.description,
    }))
}

fn apply_reversal_inverse_semantics(expected: &mut [ExpectedJournal]) -> laravel::Result<()> {
    let mut originals = BTreeMap::<String, Vec<(String, Decimal, Decimal)>>::new();
    for journal in expected.iter() {
        if !matches!(journal.state, PlannedState::Reversal(_)) {
            originals.insert(
                journal.group_key.clone(),
                journal
                    .lines
                    .iter()
                    .map(|line| (reversal_match_key(line), line.debit.clone(), line.credit.clone()))
                    .collect(),
            );
        }
    }
    for journal in expected.iter_mut() {
        let PlannedState::Reversal(target_key) = journal.state.clone() else {
            continue;
        };
        let Some(original_lines) = originals.get(&target_key).cloned() else {
            return Err(unprocessable(format!(
                "reversal journal group {} references missing source journal group {target_key}",
                journal.group_key
            )));
        };
        let mut available = original_lines
            .into_iter()
            .map(|(key, debit, credit)| (key, debit, credit, false))
            .collect::<Vec<_>>();
        let reversal_lines = journal.lines.clone();
        for reversal_line in &reversal_lines {
            let lookup_key = reversal_inverse_lookup_key(reversal_line);
            let Some((original_debit, original_credit)) = available
                .iter_mut()
                .find(|(key, _, _, used)| !*used && *key == lookup_key)
                .map(|(_, debit, credit, used)| {
                    *used = true;
                    (debit.clone(), credit.clone())
                })
            else {
                return Err(unprocessable(format!(
                    "reversal journal group {} is not the exact inverse of its explicit source journal",
                    journal.group_key
                )));
            };
            let target_line = journal
                .lines
                .iter_mut()
                .find(|line| line.object_identity_id == reversal_line.object_identity_id)
                .ok_or_else(|| laravel::Error::msg("reversal line disappeared during verification"))?;
            target_line.debit = original_credit;
            target_line.credit = original_debit;
        }
    }
    Ok(())
}

#[derive(Clone, Default)]
struct Amounts {
    debit: Decimal,
    credit: Decimal,
}

impl Amounts {
    fn zero() -> Self {
        Self {
            debit: Decimal::from(0_i64),
            credit: Decimal::from(0_i64),
        }
    }

    fn add(&mut self, debit: &Decimal, credit: &Decimal) {
        self.debit = (&self.debit + debit).round(MONEY_SCALE);
        self.credit = (&self.credit + credit).round(MONEY_SCALE);
    }

    fn net_debit(&self) -> Decimal {
        (self.debit.clone() - self.credit.clone()).round(MONEY_SCALE)
    }

    fn normal_signed(&self, normal_balance: &str) -> Decimal {
        if normal_balance == "credit" {
            (self.credit.clone() - self.debit.clone()).round(MONEY_SCALE)
        } else {
            self.net_debit()
        }
    }
}

#[derive(Clone)]
struct ActualJournalFx {
    journal_header_id: Uuid,
    currency_code: String,
    exchange_rate: Decimal,
}

#[derive(db::FromRow)]
struct ActualJournalFxRow {
    canonical_payload_json: Value,
    source_object_type: String,
    journal_header_id: Uuid,
    header_currency_code: String,
    currency_code: String,
    exchange_rate: Decimal,
}

async fn load_actual_journal_fx(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<(BTreeMap<String, ActualJournalFx>, Vec<String>)> {
    let rows: Vec<ActualJournalFxRow> = db::query!(
        "SELECT objects.canonical_payload_json,
                objects.source_object_type,
                jh.id AS journal_header_id,
                jh.currency_code AS header_currency_code,
                jl.currency_code,
                jl.exchange_rate
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = links.workspace_id
          AND objects.id = links.migration_object_id
         JOIN journal_headers jh
           ON jh.workspace_id = links.workspace_id
          AND jh.id = links.journal_header_id
         JOIN journal_lines jl
           ON jl.workspace_id = jh.workspace_id
          AND jl.journal_header_id = jh.id
          AND jl.line_number = 1
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type = 'journal_header'
           AND links.link_role = 'primary'
           AND links.assertion_state = 'linked'
           AND links.link_version = (
               SELECT max(latest.link_version)
               FROM migration_target_links latest
               WHERE latest.workspace_id = links.workspace_id
                 AND latest.object_identity_id = links.object_identity_id
                 AND latest.link_kind = links.link_kind
                 AND latest.target_type = links.target_type
                 AND latest.link_role = links.link_role
           )
         ORDER BY links.object_identity_id ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut fx_by_group = BTreeMap::<String, ActualJournalFx>::new();
    let mut conflicted_groups = BTreeSet::new();
    let mut problems = Vec::new();
    for row in rows {
        let group_key = match grouping_key(&row.canonical_payload_json) {
            Ok(Some(group_key)) => group_key,
            Ok(None) if row.source_object_type == "opening_balance" => "opening-balances".to_string(),
            Ok(None) => {
                problems.push(format!(
                    "migration journal header {} ownership lineage payload is missing its deterministic grouping key",
                    row.journal_header_id
                ));
                continue;
            }
            Err(error) => {
                problems.push(format!(
                    "migration journal header {} ownership lineage grouping evidence cannot be decoded: {error}",
                    row.journal_header_id
                ));
                continue;
            }
        };
        if row.header_currency_code != row.currency_code {
            problems.push(format!(
                "migration journal header {} currency {} does not match first-line currency {}",
                row.journal_header_id, row.header_currency_code, row.currency_code
            ));
        }
        let fx = ActualJournalFx {
            journal_header_id: row.journal_header_id,
            currency_code: row.currency_code,
            exchange_rate: row.exchange_rate,
        };
        if let Some(existing) = fx_by_group.get(&group_key)
            && (existing.journal_header_id != fx.journal_header_id
                || existing.currency_code != fx.currency_code
                || existing.exchange_rate != fx.exchange_rate)
        {
            conflicted_groups.insert(group_key.clone());
            problems.push(format!(
                "journal group {group_key} has conflicting committed journal-header FX lineage"
            ));
            continue;
        }
        fx_by_group.entry(group_key).or_insert(fx);
    }
    for group_key in conflicted_groups {
        fx_by_group.remove(&group_key);
    }
    Ok((fx_by_group, problems))
}

#[derive(db::FromRow)]
struct ActualJournalLineRow {
    journal_header_id: Uuid,
    status: String,
    entry_date: Date,
    account_id: Uuid,
    debit: Decimal,
    credit: Decimal,
    currency_code: String,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    tax_code_id: Option<Uuid>,
}

#[derive(Clone, Default)]
struct RemediationJournalArtifacts {
    header_ids: BTreeSet<Uuid>,
}

#[derive(db::FromRow, Clone)]
struct JournalRemediationArtifactLinkRow {
    object_identity_id: Uuid,
    link_role: String,
    link_version: i32,
    assertion_state: String,
    target_hash_sha256: Option<String>,
    operation_id: Option<Uuid>,
    operation_type: Option<String>,
    operation_batch_kind: Option<String>,
    operation_batch_root_id: Option<Uuid>,
    journal_header_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct ArtifactJournalLineRow {
    line_number: i32,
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

async fn inspect_remediation_journal_artifacts(
    workspace_id: Uuid,
    root_batch_id: Uuid,
) -> laravel::Result<(RemediationJournalArtifacts, Vec<String>)> {
    let rows: Vec<JournalRemediationArtifactLinkRow> = db::query!(
        "SELECT links.object_identity_id,
                links.link_role,
                links.link_version,
                links.assertion_state,
                links.target_hash_sha256,
                links.operation_id,
                operations.operation_type,
                operation_batches.batch_kind AS operation_batch_kind,
                operation_batches.root_batch_id AS operation_batch_root_id,
                links.journal_header_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         LEFT JOIN migration_operations operations
           ON operations.workspace_id = links.workspace_id
          AND operations.id = links.operation_id
         LEFT JOIN migration_batches operation_batches
           ON operation_batches.workspace_id = operations.workspace_id
          AND operation_batches.id = operations.batch_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'evidence'
           AND links.target_type = 'journal_header'
           AND links.link_role IN ('remediated_journal', 'remediation_reversal')
         ORDER BY links.object_identity_id ASC, links.link_role ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut versions_by_object_role = BTreeMap::<(Uuid, String), Vec<i32>>::new();
    let mut cycles = BTreeMap::<(Uuid, Option<Uuid>), BTreeMap<String, JournalRemediationArtifactLinkRow>>::new();
    let mut duplicate_cycle_roles = Vec::new();
    for row in rows {
        versions_by_object_role
            .entry((row.object_identity_id, row.link_role.clone()))
            .or_default()
            .push(row.link_version);
        let key = (row.object_identity_id, row.operation_id);
        if cycles
            .entry(key)
            .or_default()
            .insert(row.link_role.clone(), row)
            .is_some()
        {
            duplicate_cycle_roles.push(key);
        }
    }

    let mut artifacts = RemediationJournalArtifacts::default();
    let mut problems = Vec::new();
    for key in duplicate_cycle_roles {
        problems.push(format!(
            "corrective journal artifact lineage for source object {} contains duplicate role evidence in one remediation operation",
            key.0
        ));
    }
    for ((object_identity_id, role), mut versions) in versions_by_object_role {
        versions.sort_unstable();
        let contiguous = (1..=versions.len() as i32).collect::<Vec<_>>();
        if versions != contiguous {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} role {role} is not a contiguous versioned remediation chain"
            ));
        }
    }
    let mut pairs = BTreeMap::<(Option<Uuid>, Uuid, Uuid), Vec<Uuid>>::new();
    for ((object_identity_id, _cycle_operation), roles) in &cycles {
        let object_identity_id = *object_identity_id;
        let original = roles.get("remediated_journal");
        let reversal = roles.get("remediation_reversal");
        let (Some(original), Some(reversal)) = (original, reversal) else {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} is incomplete"
            ));
            continue;
        };
        if original.assertion_state != "linked" || reversal.assertion_state != "linked" {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} is retracted"
            ));
        }
        if original.operation_id != reversal.operation_id
            || original.operation_type.as_deref() != Some("reverse_committed_journal")
            || reversal.operation_type.as_deref() != Some("reverse_committed_journal")
        {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} does not bind one corrective journal reversal operation"
            ));
        }
        if original.operation_batch_kind.as_deref() != Some("corrective_remediation")
            || original.operation_batch_root_id != Some(root_batch_id)
        {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} does not belong to a corrective child in the verified root chain"
            ));
        }
        let (Some(original_id), Some(reversal_id)) = (original.journal_header_id, reversal.journal_header_id) else {
            problems.push(format!(
                "corrective journal artifact lineage for source object {object_identity_id} is missing typed journal-header targets"
            ));
            continue;
        };
        artifacts.header_ids.insert(original_id);
        artifacts.header_ids.insert(reversal_id);
        pairs
            .entry((original.operation_id, original_id, reversal_id))
            .or_default()
            .push(object_identity_id);
    }

    let mut artifact_objects_by_operation = BTreeMap::<Uuid, BTreeSet<Uuid>>::new();
    for ((operation_id, _, _), object_ids) in &pairs {
        if let Some(operation_id) = operation_id {
            artifact_objects_by_operation
                .entry(*operation_id)
                .or_default()
                .extend(object_ids.iter().copied());
        }
    }

    for ((operation_id, original_id, reversal_id), object_ids) in pairs {
        let original_header = load_artifact_journal_header(workspace_id, original_id).await?;
        let reversal_header = load_artifact_journal_header(workspace_id, reversal_id).await?;
        let Some(original_header) = original_header else {
            problems.push(format!("corrective remediated journal header {original_id} is missing"));
            continue;
        };
        let Some(reversal_header) = reversal_header else {
            problems.push(format!(
                "corrective remediation reversal journal header {reversal_id} is missing"
            ));
            continue;
        };
        if original_header.reversed_by_journal_id != Some(reversal_id)
            || reversal_header.reverses_journal_id != Some(original_id)
        {
            problems.push(format!(
                "corrective remediation reversal linkage between journal {original_id} and reversal {reversal_id} is not exact"
            ));
        }
        if original_header.status != "posted" || reversal_header.status != "posted" {
            problems.push(format!(
                "corrective remediation journal artifact pair {original_id}/{reversal_id} is not fully posted"
            ));
        }
        if original_header.source != "import" || reversal_header.source != "import" {
            problems.push(format!(
                "corrective remediation journal artifact pair {original_id}/{reversal_id} is not immutable migration-import sourced"
            ));
        }
        if !reversal_header
            .amendment_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("QuickBooks corrective remediation reversal for journal group "))
        {
            problems.push(format!(
                "corrective remediation reversal journal {reversal_id} does not carry deterministic corrective amendment evidence"
            ));
        }
        let original_hash = journal_header_target_hash(&original_header);
        let reversal_hash = journal_header_target_hash(&reversal_header);
        for object_identity_id in &object_ids {
            if let Some(link) = cycles
                .get(&(*object_identity_id, operation_id))
                .and_then(|roles| roles.get("remediated_journal"))
                && link.target_hash_sha256.as_deref() != Some(original_hash.as_str())
            {
                problems.push(format!(
                    "corrective remediated journal evidence for source object {object_identity_id} does not match the exact current original header state"
                ));
            }
            if let Some(link) = cycles
                .get(&(*object_identity_id, operation_id))
                .and_then(|roles| roles.get("remediation_reversal"))
                && link.target_hash_sha256.as_deref() != Some(reversal_hash.as_str())
            {
                problems.push(format!(
                    "corrective reversal journal evidence for source object {object_identity_id} does not match the exact current reversal header state"
                ));
            }
        }
        if !reversal_exactly_inverts(workspace_id, original_id, reversal_id).await? {
            problems.push(format!(
                "corrective remediation reversal journal {reversal_id} does not exactly invert remediated journal {original_id}"
            ));
        }
        let active_original_ownership: i64 = db::query!(
            "SELECT COUNT(*)::bigint
             FROM migration_target_links links
             JOIN migration_object_identities identities
               ON identities.workspace_id = links.workspace_id
              AND identities.id = links.object_identity_id
             JOIN journal_lines lines
               ON lines.workspace_id = links.workspace_id
              AND lines.id = links.journal_line_id
             WHERE links.workspace_id = {workspace_id}
               AND identities.root_batch_id = {root_batch_id}
               AND lines.journal_header_id = {original_id}
               AND links.link_kind = 'ownership'
               AND links.target_type = 'journal_line'
               AND links.link_role = 'primary'
               AND links.assertion_state = 'linked'
               AND links.link_version = (
                   SELECT max(latest.link_version)
                   FROM migration_target_links latest
                   WHERE latest.workspace_id = links.workspace_id
                     AND latest.object_identity_id = links.object_identity_id
                     AND latest.link_kind = links.link_kind
                     AND latest.target_type = links.target_type
                     AND latest.link_role = links.link_role
               )"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        if active_original_ownership != 0 {
            problems.push(format!(
                "corrective remediated journal {original_id} still has active generated ownership lineage"
            ));
        }
        if operation_id.is_none() {
            problems.push(format!(
                "corrective remediation artifact pair {original_id}/{reversal_id} is missing its generating operation"
            ));
        }
    }
    for (operation_id, artifact_object_ids) in artifact_objects_by_operation {
        let retracted_object_ids: Vec<Uuid> = db::query!(
            "SELECT DISTINCT object_identity_id
             FROM migration_target_links
             WHERE workspace_id = {workspace_id}
               AND operation_id = {operation_id}
               AND assertion_state = 'retracted_error'
             ORDER BY object_identity_id ASC"
        )
        .select_as()
        .await?;
        if artifact_object_ids != retracted_object_ids.into_iter().collect::<BTreeSet<_>>() {
            problems.push(format!(
                "corrective journal artifact evidence for operation {operation_id} does not cover exactly the source objects whose generated lineage it retracted"
            ));
        }
    }
    Ok((artifacts, problems))
}

async fn load_artifact_journal_header(
    workspace_id: Uuid,
    journal_header_id: Uuid,
) -> laravel::Result<Option<JournalHeaderSnapshot>> {
    db::query!(
        "SELECT entry_number, entry_date, transaction_type, status, description, reference,
                currency_code, party_id, reverses_journal_id, reversed_by_journal_id, amendment_reason, source
         FROM journal_headers
         WHERE workspace_id = {workspace_id} AND id = {journal_header_id}"
    )
    .select_one_as()
    .await
}

async fn load_artifact_journal_lines(
    workspace_id: Uuid,
    journal_header_id: Uuid,
) -> laravel::Result<Vec<ArtifactJournalLineRow>> {
    db::query!(
        "SELECT line_number, account_id, debit, credit, currency_code, exchange_rate,
                foreign_debit, foreign_credit, party_id, tax_code_id, dimension_id, location_dimension_id
         FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {journal_header_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await
}

async fn reversal_exactly_inverts(workspace_id: Uuid, original_id: Uuid, reversal_id: Uuid) -> laravel::Result<bool> {
    let original = load_artifact_journal_lines(workspace_id, original_id).await?;
    let reversal = load_artifact_journal_lines(workspace_id, reversal_id).await?;
    if original.len() != reversal.len() {
        return Ok(false);
    }
    for (original, reversal) in original.iter().zip(reversal.iter()) {
        if original.line_number != reversal.line_number
            || original.account_id != reversal.account_id
            || original.debit != reversal.credit
            || original.credit != reversal.debit
            || original.currency_code != reversal.currency_code
            || original.exchange_rate != reversal.exchange_rate
            || original.foreign_debit != reversal.foreign_credit
            || original.foreign_credit != reversal.foreign_debit
            || original.party_id != reversal.party_id
            || original.tax_code_id != reversal.tax_code_id
            || original.dimension_id != reversal.dimension_id
            || original.location_dimension_id != reversal.location_dimension_id
        {
            return Ok(false);
        }
    }
    Ok(true)
}

struct ActualLedger {
    lines: Vec<ActualJournalLineRow>,
    header_count: i64,
    debit_total: Decimal,
    credit_total: Decimal,
    tax_amounts: BTreeMap<(Uuid, Uuid), Amounts>,
    nonmigration_header_count: i64,
    draft_header_count: i64,
}

async fn load_actual_ledger(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    remediation_artifacts: &RemediationJournalArtifacts,
) -> laravel::Result<ActualLedger> {
    let lines: Vec<ActualJournalLineRow> = db::query!(
        "SELECT jh.id AS journal_header_id,
                jh.status,
                jh.entry_date,
                jl.account_id,
                jl.debit,
                jl.credit,
                jl.currency_code,
                jl.foreign_debit,
                jl.foreign_credit,
                jl.tax_code_id
         FROM journal_headers jh
         JOIN journal_lines jl
           ON jl.workspace_id = jh.workspace_id
          AND jl.journal_header_id = jh.id
         WHERE jh.workspace_id = {workspace_id}
         ORDER BY jh.id ASC, jl.line_number ASC"
    )
    .select_as()
    .await?;
    let lines = lines
        .into_iter()
        .filter(|line| !remediation_artifacts.header_ids.contains(&line.journal_header_id))
        .collect::<Vec<_>>();
    let migration_headers: Vec<Uuid> = db::query!(
        "SELECT DISTINCT links.journal_header_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_objects link_objects
           ON link_objects.workspace_id = links.workspace_id
          AND link_objects.id = links.migration_object_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.target_type = 'journal_header'
           AND links.assertion_state = 'linked'
           AND links.journal_header_id IS NOT NULL"
    )
    .select_as()
    .await?;
    let migration_header_set = migration_headers.into_iter().collect::<BTreeSet<_>>();
    let all_headers = lines
        .iter()
        .map(|line| (line.journal_header_id, line.status.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut tax_amounts = BTreeMap::<(Uuid, Uuid), Amounts>::new();
    let zero = Decimal::from(0_i64);
    let mut debit_total = zero.clone();
    let mut credit_total = zero.clone();
    for line in &lines {
        debit_total = (&debit_total + &line.debit).round(MONEY_SCALE);
        credit_total = (&credit_total + &line.credit).round(MONEY_SCALE);
        if line.status == "posted"
            && let Some(tax_code_id) = line.tax_code_id
        {
            tax_amounts
                .entry((tax_code_id, line.account_id))
                .or_insert_with(Amounts::zero)
                .add(&line.debit, &line.credit);
        }
    }
    let nonmigration_header_count = all_headers
        .keys()
        .filter(|header_id| !migration_header_set.contains(*header_id))
        .count() as i64;
    let draft_header_count = all_headers.values().filter(|status| status.as_str() == "draft").count() as i64;
    Ok(ActualLedger {
        header_count: all_headers.len() as i64,
        debit_total,
        credit_total,
        tax_amounts,
        nonmigration_header_count,
        draft_header_count,
        lines,
    })
}

#[derive(Clone, Default)]
struct BankAmounts {
    count: i64,
    inflow: Decimal,
    outflow: Decimal,
}

impl BankAmounts {
    fn zero() -> Self {
        Self {
            count: 0,
            inflow: Decimal::from(0_i64),
            outflow: Decimal::from(0_i64),
        }
    }

    fn add(&mut self, amount: &Decimal, direction: &str) {
        self.count += 1;
        if direction == "inflow" {
            self.inflow = (&self.inflow + amount).round(MONEY_SCALE);
        } else {
            self.outflow = (&self.outflow + &(-amount.clone())).round(MONEY_SCALE);
        }
    }
}

#[derive(db::FromRow)]
struct ActualBankRow {
    object_identity_id: Uuid,
    financial_account_id: Uuid,
    amount: Decimal,
    direction: String,
}

#[derive(db::FromRow)]
struct CommittedReferenceLinkRow {
    object_identity_id: Uuid,
    target_type: String,
    assertion_state: String,
    action: String,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    financial_account_id: Option<Uuid>,
    approved_mapping_decision_id: Option<Uuid>,
    approved_mapping_version: Option<i32>,
    approved_mapping_sha256: Option<String>,
    approved_mapping_dependency_sha256: Option<String>,
}

fn committed_reference_target_id(row: &CommittedReferenceLinkRow) -> Option<Uuid> {
    match row.target_type.as_str() {
        "account" => row.account_id,
        "party" => row.party_id,
        "tax_code" => row.tax_code_id,
        "dimension" => row.dimension_id,
        "financial_account" => row.financial_account_id,
        _ => None,
    }
}

async fn validate_committed_reference_links(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    oracle: &VerificationOracle,
) -> laravel::Result<Vec<String>> {
    let rows: Vec<CommittedReferenceLinkRow> = db::query!(
        "SELECT links.object_identity_id,
                links.target_type,
                links.assertion_state,
                links.action,
                links.account_id,
                links.party_id,
                links.tax_code_id,
                links.dimension_id,
                links.financial_account_id,
                links.approved_mapping_decision_id,
                links.approved_mapping_version,
                links.approved_mapping_sha256,
                links.approved_mapping_dependency_sha256
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type IN ('account', 'party', 'tax_code', 'dimension', 'financial_account')
           AND links.link_role = 'primary'
         ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_version ASC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest = BTreeMap::<(Uuid, String), CommittedReferenceLinkRow>::new();
    for row in rows {
        latest.insert((row.object_identity_id, row.target_type.clone()), row);
    }

    let mut problems = Vec::new();
    for ((object_identity_id, subject_type), expected) in &oracle.targets {
        let key = (*object_identity_id, subject_type.clone());
        let Some(actual) = latest.get(&key) else {
            problems.push(format!(
                "approved {subject_type} target evidence for source object {object_identity_id} has no committed ownership target link"
            ));
            continue;
        };
        if actual.assertion_state != "linked" {
            problems.push(format!(
                "approved {subject_type} target evidence for source object {object_identity_id} is superseded by a retracted ownership link"
            ));
            continue;
        }
        let mut mismatches = Vec::new();
        if committed_reference_target_id(actual) != Some(expected.target_id) {
            mismatches.push(format!(
                "target id {:?} differs from immutable oracle target {}",
                committed_reference_target_id(actual),
                expected.target_id
            ));
        }
        let expected_action = if expected.decision_type == "create_new" {
            "created"
        } else {
            "reused_existing"
        };
        if actual.action != expected_action {
            mismatches.push(format!(
                "link action {} differs from immutable decision action {expected_action}",
                actual.action
            ));
        }
        if actual.approved_mapping_decision_id != Some(expected.decision_id) {
            mismatches.push("approved mapping decision id differs".to_string());
        }
        if actual.approved_mapping_version != Some(expected.mapping_version) {
            mismatches.push("approved immutable mapping version differs".to_string());
        }
        if actual.approved_mapping_sha256.as_deref() != Some(expected.decision_sha256.as_str()) {
            mismatches.push("approved immutable decision hash differs".to_string());
        }
        if actual.approved_mapping_dependency_sha256.as_deref()
            != Some(expected.decision_dependency_input_sha256.as_str())
        {
            mismatches.push("approved immutable dependency-evidence hash differs".to_string());
        }
        if !mismatches.is_empty() {
            problems.push(format!(
                "committed {subject_type} ownership link for source object {object_identity_id} does not match immutable approved mapping evidence: {}",
                mismatches.join("; ")
            ));
        }
    }

    for ((object_identity_id, target_type), actual) in latest {
        if actual.assertion_state == "linked"
            && !oracle.targets.contains_key(&(object_identity_id, target_type.clone()))
        {
            problems.push(format!(
                "committed {target_type} ownership link for source object {object_identity_id} has no matching approved immutable mapping oracle evidence"
            ));
        }
    }
    Ok(problems)
}

#[derive(db::FromRow)]
struct CommittedJournalReferenceRow {
    object_identity_id: Uuid,
    target_type: String,
    link_role: String,
    assertion_state: String,
    target_hash_sha256: Option<String>,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
}

fn committed_journal_reference_target_id(row: &CommittedJournalReferenceRow) -> Option<Uuid> {
    match row.target_type.as_str() {
        "account" => row.account_id,
        "party" => row.party_id,
        "tax_code" => row.tax_code_id,
        "dimension" => row.dimension_id,
        _ => None,
    }
}

#[derive(db::FromRow, Clone)]
struct CommittedJournalLineEffectRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    link_object_identity_id: Uuid,
    assertion_state: String,
    action: String,
    target_hash_sha256: Option<String>,
    operation_id: Option<Uuid>,
    operation_type: Option<String>,
    journal_line_id: Option<Uuid>,
    line_number: i32,
    journal_header_id: Uuid,
    account_id: Uuid,
    line_description: Option<String>,
    debit: Decimal,
    credit: Decimal,
    line_currency_code: String,
    exchange_rate: Decimal,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    line_party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    location_dimension_id: Option<Uuid>,
    entry_number: String,
    entry_date: Date,
    transaction_type: String,
    header_status: String,
    header_description: String,
    header_reference: Option<String>,
    header_currency_code: String,
    header_party_id: Option<Uuid>,
    reverses_journal_id: Option<Uuid>,
    reversed_by_journal_id: Option<Uuid>,
    amendment_reason: Option<String>,
    header_source: String,
}

impl CommittedJournalLineEffectRow {
    fn line_evidence(&self) -> JournalLineTargetEvidence {
        JournalLineTargetEvidence {
            account_id: self.account_id,
            credit: self.credit.clone(),
            currency_code: self.line_currency_code.clone(),
            debit: self.debit.clone(),
            description: self.line_description.clone(),
            dimension_id: self.dimension_id,
            exchange_rate: self.exchange_rate.clone(),
            foreign_credit: self.foreign_credit.clone(),
            foreign_debit: self.foreign_debit.clone(),
            journal_header_id: self.journal_header_id,
            line_number: self.line_number,
            location_dimension_id: self.location_dimension_id,
            party_id: self.line_party_id,
            tax_code_id: self.tax_code_id,
        }
    }

    fn header_snapshot(&self) -> JournalHeaderSnapshot {
        JournalHeaderSnapshot {
            entry_number: self.entry_number.clone(),
            entry_date: self.entry_date,
            transaction_type: self.transaction_type.clone(),
            status: self.header_status.clone(),
            description: self.header_description.clone(),
            reference: self.header_reference.clone(),
            currency_code: self.header_currency_code.clone(),
            party_id: self.header_party_id,
            reverses_journal_id: self.reverses_journal_id,
            reversed_by_journal_id: self.reversed_by_journal_id,
            amendment_reason: self.amendment_reason.clone(),
            source: self.header_source.clone(),
        }
    }
}

#[derive(db::FromRow)]
struct CommittedJournalHeaderLinkRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    link_object_identity_id: Uuid,
    link_kind: String,
    link_role: String,
    assertion_state: String,
    action: String,
    target_hash_sha256: Option<String>,
    operation_id: Option<Uuid>,
    operation_type: Option<String>,
    journal_header_id: Option<Uuid>,
}

fn decimal_effect_equal(left: &Decimal, right: &Decimal) -> bool {
    decimal_key(left) == decimal_key(right)
}

fn compare_committed_journal_line(
    expected: &ExpectedLine,
    expected_line_number: i32,
    expected_journal: &ExpectedJournal,
    actual: &CommittedJournalLineEffectRow,
) -> Vec<String> {
    let mut mismatches = Vec::new();
    if actual.line_number != expected_line_number {
        mismatches.push(format!(
            "line_number expected {expected_line_number} but committed line has {}",
            actual.line_number
        ));
    }
    if actual.account_id != expected.account_id {
        mismatches.push("account_id does not match the independently approved immutable account oracle".to_string());
    }
    for (label, actual_value, expected_value) in [
        ("debit", &actual.debit, &expected.debit),
        ("credit", &actual.credit, &expected.credit),
        ("foreign_debit", &actual.foreign_debit, &expected.foreign_debit),
        ("foreign_credit", &actual.foreign_credit, &expected.foreign_credit),
    ] {
        if !decimal_effect_equal(actual_value, expected_value) {
            mismatches.push(format!(
                "{label} expected exact scale-8 {} but committed line has {}",
                decimal_key(expected_value),
                decimal_key(actual_value)
            ));
        }
    }
    let expected_rate = expected_journal
        .exchange_rate
        .clone()
        .unwrap_or_else(|| Decimal::from(1_i64));
    if !decimal_effect_equal(&actual.exchange_rate, &expected_rate) {
        mismatches.push(format!(
            "exchange_rate expected exact scale-8 {} but committed line has {}",
            decimal_key(&expected_rate),
            decimal_key(&actual.exchange_rate)
        ));
    }
    if actual.line_currency_code != expected_journal.currency_code {
        mismatches.push("line currency_code does not match immutable journal-group currency evidence".to_string());
    }
    for (label, actual_value, expected_value) in [
        ("party_id", actual.line_party_id, expected.party_id),
        ("tax_code_id", actual.tax_code_id, expected.tax_code_id),
        ("dimension_id", actual.dimension_id, expected.dimension_id),
        (
            "location_dimension_id",
            actual.location_dimension_id,
            expected.location_dimension_id,
        ),
    ] {
        if actual_value != expected_value {
            mismatches.push(format!(
                "{label} does not match the independently approved immutable reference oracle"
            ));
        }
    }
    if actual.line_description != expected.description {
        mismatches.push("line description does not match immutable source memo evidence".to_string());
    }
    mismatches
}

fn expected_committed_journal_status(state: &PlannedState) -> &'static str {
    match state {
        PlannedState::Voided => "void",
        PlannedState::Normal | PlannedState::Reversal(_) => "posted",
    }
}

fn compare_committed_journal_header(expected: &ExpectedJournal, actual: &JournalHeaderSnapshot) -> Vec<String> {
    let mut mismatches = Vec::new();
    if actual.entry_date != expected.entry_date {
        mismatches.push(format!(
            "entry_date expected {} from immutable source evidence but committed header has {}",
            expected.entry_date, actual.entry_date
        ));
    }
    if actual.status != expected_committed_journal_status(&expected.state) {
        mismatches.push(format!(
            "lifecycle status expected {} but committed header has {}",
            expected_committed_journal_status(&expected.state),
            actual.status
        ));
    }
    if actual.currency_code != expected.currency_code {
        mismatches.push("header currency_code does not match immutable journal-group currency evidence".to_string());
    }
    if actual.description != expected.description {
        mismatches.push("header description does not match immutable journal-group memo evidence".to_string());
    }
    if actual.reference != expected.reference {
        mismatches.push("header reference does not match immutable journal-group reference evidence".to_string());
    }
    if actual.transaction_type != "journal" {
        mismatches.push(format!(
            "transaction_type expected journal but committed header has {}",
            actual.transaction_type
        ));
    }
    if actual.source != "import" {
        mismatches.push(format!(
            "source expected import but committed header has {}",
            actual.source
        ));
    }
    if actual.party_id.is_some() {
        mismatches.push("migration journal header unexpectedly carries a header-level party".to_string());
    }
    let expected_amendment_reason = match &expected.state {
        PlannedState::Reversal(target) => Some(format!(
            "QuickBooks migration reversal for source journal group {target}"
        )),
        PlannedState::Normal | PlannedState::Voided => None,
    };
    if actual.amendment_reason != expected_amendment_reason {
        mismatches.push("amendment_reason does not match deterministic migration reversal evidence".to_string());
    }
    mismatches
}

async fn validate_committed_journal_effects(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    expected: &[ExpectedJournal],
) -> laravel::Result<Vec<String>> {
    let mut problems = Vec::new();
    let line_rows: Vec<CommittedJournalLineEffectRow> = db::query!(
        "SELECT links.object_identity_id,
                links.migration_object_id,
                link_objects.object_identity_id AS link_object_identity_id,
                links.assertion_state,
                links.action,
                links.target_hash_sha256,
                links.operation_id,
                operations.operation_type,
                links.journal_line_id,
                lines.line_number,
                lines.journal_header_id,
                lines.account_id,
                lines.description AS line_description,
                lines.debit,
                lines.credit,
                lines.currency_code AS line_currency_code,
                lines.exchange_rate,
                lines.foreign_debit,
                lines.foreign_credit,
                lines.party_id AS line_party_id,
                lines.tax_code_id,
                lines.dimension_id,
                lines.location_dimension_id,
                headers.entry_number,
                headers.entry_date,
                headers.transaction_type,
                headers.status AS header_status,
                headers.description AS header_description,
                headers.reference AS header_reference,
                headers.currency_code AS header_currency_code,
                headers.party_id AS header_party_id,
                headers.reverses_journal_id,
                headers.reversed_by_journal_id,
                headers.amendment_reason,
                headers.source AS header_source
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_objects link_objects
           ON link_objects.workspace_id = links.workspace_id
          AND link_objects.id = links.migration_object_id
         LEFT JOIN migration_operations operations
           ON operations.workspace_id = links.workspace_id
          AND operations.id = links.operation_id
         JOIN journal_lines lines
           ON lines.workspace_id = links.workspace_id
          AND lines.id = links.journal_line_id
         JOIN journal_headers headers
           ON headers.workspace_id = lines.workspace_id
          AND headers.id = lines.journal_header_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type = 'journal_line'
           AND links.link_role = 'primary'
         ORDER BY links.object_identity_id ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest_lines = BTreeMap::<Uuid, CommittedJournalLineEffectRow>::new();
    for row in line_rows {
        latest_lines.entry(row.object_identity_id).or_insert(row);
    }

    let header_link_rows: Vec<CommittedJournalHeaderLinkRow> = db::query!(
        "SELECT links.object_identity_id,
                links.migration_object_id,
                link_objects.object_identity_id AS link_object_identity_id,
                links.link_kind,
                links.link_role,
                links.assertion_state,
                links.action,
                links.target_hash_sha256,
                links.operation_id,
                operations.operation_type,
                links.journal_header_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_objects link_objects
           ON link_objects.workspace_id = links.workspace_id
          AND link_objects.id = links.migration_object_id
         LEFT JOIN migration_operations operations
           ON operations.workspace_id = links.workspace_id
          AND operations.id = links.operation_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.target_type = 'journal_header'
           AND links.link_role IN ('primary', 'journal_header', 'reversed_journal')
         ORDER BY links.object_identity_id ASC, links.link_kind ASC, links.link_role ASC,
                  links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest_header_links = BTreeMap::<(Uuid, String, String), CommittedJournalHeaderLinkRow>::new();
    for row in header_link_rows {
        latest_header_links
            .entry((row.object_identity_id, row.link_kind.clone(), row.link_role.clone()))
            .or_insert(row);
    }

    let mut expected_objects = BTreeMap::<Uuid, (usize, usize)>::new();
    for (journal_index, journal) in expected.iter().enumerate() {
        for (line_index, line) in journal.lines.iter().enumerate() {
            if expected_objects
                .insert(line.object_identity_id, (journal_index, line_index))
                .is_some()
            {
                problems.push(format!(
                    "independently recomputed journal oracle contains duplicate source object {}",
                    line.object_identity_id
                ));
            }
        }
    }

    for (object_identity_id, row) in &latest_lines {
        if row.assertion_state == "linked" && !expected_objects.contains_key(object_identity_id) {
            problems.push(format!(
                "committed journal-line ownership lineage exists for source object {object_identity_id}, which has no independently recomputed journal-line expectation"
            ));
        }
    }

    let mut rows_by_group = BTreeMap::<usize, Vec<(usize, CommittedJournalLineEffectRow)>>::new();
    for (journal_index, journal) in expected.iter().enumerate() {
        for (line_index, line) in journal.lines.iter().enumerate() {
            let object_identity_id = line.object_identity_id;
            let Some(actual) = latest_lines.get(&object_identity_id) else {
                problems.push(format!(
                    "journal source object {object_identity_id} is missing generated journal-line ownership lineage"
                ));
                continue;
            };
            if actual.assertion_state != "linked" {
                problems.push(format!(
                    "journal source object {object_identity_id} generated journal-line ownership lineage is retracted"
                ));
                continue;
            }
            if actual.action != "created" {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership action {} is not migration-generated creation lineage",
                    actual.action
                ));
            }
            if actual.link_object_identity_id != object_identity_id {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership lineage references immutable object version {} belonging to object identity {}",
                    actual.migration_object_id, actual.link_object_identity_id
                ));
            }
            if actual.operation_id.is_none() {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership lineage is missing its generating operation"
                ));
            } else if !matches!(
                actual.operation_type.as_deref(),
                Some("commit_journal_history" | "reverse_committed_journal")
            ) {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership lineage does not bind a journal-history commit or corrective reversal operation"
                ));
            }
            if actual.journal_line_id.is_none() {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership lineage is missing its typed target id"
                ));
                continue;
            }
            let actual_hash = journal_line_target_hash_evidence(&actual.line_evidence());
            if actual.target_hash_sha256.as_deref() != Some(actual_hash.as_str()) {
                problems.push(format!(
                    "journal source object {object_identity_id} journal-line ownership target hash does not match the committed line's exact generated state"
                ));
            }
            for mismatch in compare_committed_journal_line(line, (line_index + 1) as i32, journal, actual) {
                problems.push(format!(
                    "journal source object {object_identity_id} committed line mismatch: {mismatch}"
                ));
            }
            rows_by_group
                .entry(journal_index)
                .or_default()
                .push((line_index, actual.clone()));
        }
    }

    let mut actual_header_by_group = BTreeMap::<String, Uuid>::new();
    let mut snapshot_by_header = BTreeMap::<Uuid, JournalHeaderSnapshot>::new();
    for (journal_index, journal) in expected.iter().enumerate() {
        let Some(rows) = rows_by_group.get(&journal_index) else {
            continue;
        };
        if rows.len() != journal.lines.len() {
            continue;
        }
        let operation_ids = rows.iter().map(|(_, row)| row.operation_id).collect::<BTreeSet<_>>();
        if operation_ids.len() != 1 {
            problems.push(format!(
                "journal group {} generated lines were not produced by one atomic journal-history commit operation",
                journal.group_key
            ));
        }
        let header_ids = rows
            .iter()
            .map(|(_, row)| row.journal_header_id)
            .collect::<BTreeSet<_>>();
        if header_ids.len() != 1 {
            problems.push(format!(
                "journal group {} generated lines are split across multiple committed journal headers",
                journal.group_key
            ));
            continue;
        }
        let header_id = *header_ids.iter().next().expect("one header id");
        let first = &rows[0].1;
        let snapshot = first.header_snapshot();
        for mismatch in compare_committed_journal_header(journal, &snapshot) {
            problems.push(format!(
                "journal group {} committed header {header_id} mismatch: {mismatch}",
                journal.group_key
            ));
        }
        actual_header_by_group.insert(journal.group_key.clone(), header_id);
        snapshot_by_header.insert(header_id, snapshot);
    }

    for journal in expected {
        let Some(actual_header_id) = actual_header_by_group.get(&journal.group_key).copied() else {
            continue;
        };
        let Some(snapshot) = snapshot_by_header.get(&actual_header_id) else {
            continue;
        };
        match &journal.state {
            PlannedState::Reversal(target_key) => {
                let expected_original = actual_header_by_group.get(target_key).copied();
                if Some(snapshot.reverses_journal_id) != expected_original.map(Some) {
                    problems.push(format!(
                        "journal group {} reversal linkage {:?} does not bind the committed source journal group {target_key}",
                        journal.group_key, snapshot.reverses_journal_id
                    ));
                }
                if let Some(original_header_id) = expected_original
                    && let Some(original_snapshot) = snapshot_by_header.get(&original_header_id)
                    && original_snapshot.reversed_by_journal_id != Some(actual_header_id)
                {
                    problems.push(format!(
                        "journal group {target_key} reversed_by linkage does not point back to committed reversal group {}",
                        journal.group_key
                    ));
                }
            }
            PlannedState::Normal | PlannedState::Voided => {
                if snapshot.reverses_journal_id.is_some() {
                    problems.push(format!(
                        "journal group {} is not reversal evidence but committed header has a reverses_journal_id",
                        journal.group_key
                    ));
                }
                let has_reversal = expected.iter().any(
                    |candidate| matches!(&candidate.state, PlannedState::Reversal(target) if target == &journal.group_key),
                );
                if !has_reversal && snapshot.reversed_by_journal_id.is_some() {
                    problems.push(format!(
                        "journal group {} has no immutable reversal evidence but committed header is marked reversed",
                        journal.group_key
                    ));
                }
            }
        }
    }

    for (journal_index, journal) in expected.iter().enumerate() {
        let Some(actual_header_id) = actual_header_by_group.get(&journal.group_key).copied() else {
            continue;
        };
        let Some(actual_header_snapshot) = snapshot_by_header.get(&actual_header_id) else {
            continue;
        };
        let actual_header_hash = journal_header_target_hash(actual_header_snapshot);
        for (line_index, line) in journal.lines.iter().enumerate() {
            let object_identity_id = line.object_identity_id;
            let evidence_key = (object_identity_id, "evidence".to_string(), "journal_header".to_string());
            match latest_header_links.get(&evidence_key) {
                Some(link) if link.assertion_state == "linked" => {
                    if link.action != "evidenced" {
                        problems.push(format!(
                            "journal source object {object_identity_id} journal-header evidence action {} is not evidenced",
                            link.action
                        ));
                    }
                    if link.journal_header_id != Some(actual_header_id) {
                        problems.push(format!(
                            "journal source object {object_identity_id} journal-header evidence does not bind its generated committed header"
                        ));
                    }
                    if link.target_hash_sha256.as_deref() != Some(actual_header_hash.as_str()) {
                        problems.push(format!(
                            "journal source object {object_identity_id} journal-header evidence target hash does not match the committed header's exact generated state"
                        ));
                    }
                }
                Some(_) => problems.push(format!(
                    "journal source object {object_identity_id} journal-header evidence lineage is retracted"
                )),
                None => problems.push(format!(
                    "journal source object {object_identity_id} is missing generated journal-header evidence lineage"
                )),
            }

            let ownership_key = (object_identity_id, "ownership".to_string(), "primary".to_string());
            let ownership = latest_header_links.get(&ownership_key);
            if line_index == 0 {
                match ownership {
                    Some(link) if link.assertion_state == "linked" => {
                        if link.action != "created" {
                            problems.push(format!(
                                "journal source object {object_identity_id} journal-header ownership action {} is not migration-generated creation lineage",
                                link.action
                            ));
                        }
                        if link.journal_header_id != Some(actual_header_id) {
                            problems.push(format!(
                                "journal source object {object_identity_id} journal-header ownership does not bind its generated committed header"
                            ));
                        }
                        if link.target_hash_sha256.as_deref() != Some(actual_header_hash.as_str()) {
                            problems.push(format!(
                                "journal source object {object_identity_id} journal-header ownership target hash does not match the committed header's exact generated state"
                            ));
                        }
                    }
                    Some(_) => problems.push(format!(
                        "journal source object {object_identity_id} primary journal-header ownership lineage is retracted"
                    )),
                    None => problems.push(format!(
                        "first canonical journal source object {object_identity_id} is missing generated journal-header ownership lineage"
                    )),
                }
            } else if ownership.is_some_and(|link| link.assertion_state == "linked") {
                problems.push(format!(
                    "non-first canonical journal source object {object_identity_id} unexpectedly owns the generated journal header"
                ));
            }

            let reversal_key = (
                object_identity_id,
                "evidence".to_string(),
                "reversed_journal".to_string(),
            );
            let reversal_link = latest_header_links.get(&reversal_key);
            match &journal.state {
                PlannedState::Reversal(target_key) => {
                    let expected_original_id = actual_header_by_group.get(target_key).copied();
                    match (reversal_link, expected_original_id) {
                        (Some(link), Some(original_id)) if link.assertion_state == "linked" => {
                            if link.action != "evidenced" {
                                problems.push(format!(
                                    "journal source object {object_identity_id} reversed-journal evidence action {} is not evidenced",
                                    link.action
                                ));
                            }
                            if link.journal_header_id != Some(original_id) {
                                problems.push(format!(
                                    "journal source object {object_identity_id} reversed-journal evidence does not bind the committed original journal header"
                                ));
                            }
                            if let Some(original_snapshot) = snapshot_by_header.get(&original_id) {
                                let original_hash = journal_header_target_hash(original_snapshot);
                                if link.target_hash_sha256.as_deref() != Some(original_hash.as_str()) {
                                    problems.push(format!(
                                        "journal source object {object_identity_id} reversed-journal evidence target hash does not match the committed original header's exact generated state"
                                    ));
                                }
                            }
                        }
                        (Some(_), _) => problems.push(format!(
                            "journal source object {object_identity_id} reversed-journal evidence lineage is retracted or its committed original is unavailable"
                        )),
                        (None, _) => problems.push(format!(
                            "reversal journal source object {object_identity_id} is missing reversed-journal evidence lineage"
                        )),
                    }
                }
                PlannedState::Normal | PlannedState::Voided => {
                    if reversal_link.is_some_and(|link| link.assertion_state == "linked") {
                        problems.push(format!(
                            "non-reversal journal source object {object_identity_id} unexpectedly has reversed-journal evidence lineage"
                        ));
                    }
                }
            }
        }
        let _ = journal_index;
    }

    for ((object_identity_id, link_kind, link_role), link) in &latest_header_links {
        if link.assertion_state != "linked" {
            continue;
        }
        let Some((journal_index, line_index)) = expected_objects.get(object_identity_id).copied() else {
            problems.push(format!(
                "committed journal-header {link_kind}/{link_role} lineage exists for source object {object_identity_id}, which has no independently recomputed journal expectation"
            ));
            continue;
        };
        if link.operation_id.is_some()
            && !matches!(
                link.operation_type.as_deref(),
                Some("commit_journal_history" | "reverse_committed_journal")
            )
        {
            problems.push(format!(
                "journal source object {object_identity_id} generated journal-header {link_kind}/{link_role} lineage does not bind a journal-history commit or corrective reversal operation"
            ));
        }
        if link.link_object_identity_id != *object_identity_id {
            problems.push(format!(
                "journal source object {object_identity_id} journal-header {link_kind}/{link_role} lineage references immutable object version {} belonging to object identity {}",
                link.migration_object_id, link.link_object_identity_id
            ));
        }
        if let Some(line_link) = latest_lines.get(object_identity_id) {
            if link.migration_object_id != line_link.migration_object_id {
                problems.push(format!(
                    "journal source object {object_identity_id} generated journal-header {link_kind}/{link_role} lineage binds a different immutable object version than its journal-line ownership"
                ));
            }
            if link.operation_id != line_link.operation_id {
                problems.push(format!(
                    "journal source object {object_identity_id} generated journal-header {link_kind}/{link_role} lineage was not produced by the same operation as its journal-line ownership"
                ));
            }
        }
        let legitimate = match (link_kind.as_str(), link_role.as_str()) {
            ("evidence", "journal_header") => true,
            ("ownership", "primary") => line_index == 0,
            ("evidence", "reversed_journal") => {
                matches!(&expected[journal_index].state, PlannedState::Reversal(_))
            }
            _ => false,
        };
        if !legitimate {
            problems.push(format!(
                "journal source object {object_identity_id} has unexpected generated journal-header {link_kind}/{link_role} lineage"
            ));
        }
    }
    Ok(problems)
}

async fn validate_committed_journal_reference_links(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    expected_journals: &[ExpectedJournal],
) -> laravel::Result<Vec<String>> {
    let mut expected = BTreeMap::<(Uuid, String, String), Uuid>::new();
    let mut problems = Vec::new();
    for journal in expected_journals {
        for line in &journal.lines {
            let mut insert_expected = |target_type: &str, link_role: &str, target_id: Uuid| {
                let key = (line.object_identity_id, target_type.to_string(), link_role.to_string());
                if let Some(existing) = expected.insert(key.clone(), target_id)
                    && existing != target_id
                {
                    problems.push(format!(
                        "journal source object {} has conflicting independently recomputed {target_type} reference targets",
                        line.object_identity_id
                    ));
                }
            };
            insert_expected("account", "account", line.account_id);
            if let Some(target_id) = line.party_id {
                insert_expected("party", "party", target_id);
            }
            if let Some(target_id) = line.tax_code_id {
                insert_expected("tax_code", "tax_code", target_id);
            }
            if let Some(target_id) = line.dimension_id {
                insert_expected("dimension", "dimension", target_id);
            }
            if let Some(target_id) = line.location_dimension_id {
                insert_expected("dimension", "location_dimension", target_id);
            }
        }
    }

    let rows: Vec<CommittedJournalReferenceRow> = db::query!(
        "SELECT links.object_identity_id,
                links.target_type,
                links.link_role,
                links.assertion_state,
                links.target_hash_sha256,
                links.account_id,
                links.party_id,
                links.tax_code_id,
                links.dimension_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'usage'
           AND links.target_type IN ('account', 'party', 'tax_code', 'dimension')
           AND links.link_role IN ('account', 'party', 'tax_code', 'dimension', 'location_dimension')
         ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_role ASC, links.link_version ASC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest = BTreeMap::<(Uuid, String, String), CommittedJournalReferenceRow>::new();
    for row in rows {
        latest.insert(
            (row.object_identity_id, row.target_type.clone(), row.link_role.clone()),
            row,
        );
    }

    for (key, expected_target_id) in &expected {
        let (object_identity_id, target_type, link_role) = key;
        let Some(actual) = latest.get(key) else {
            problems.push(format!(
                "journal source object {object_identity_id} is missing committed {target_type}/{link_role} reference usage lineage"
            ));
            continue;
        };
        if actual.assertion_state != "linked" {
            problems.push(format!(
                "journal source object {object_identity_id} committed {target_type}/{link_role} reference usage lineage is retracted"
            ));
            continue;
        }
        if committed_journal_reference_target_id(actual) != Some(*expected_target_id) {
            problems.push(format!(
                "journal source object {object_identity_id} committed {target_type}/{link_role} reference target {:?} does not match the independent immutable mapping oracle target {expected_target_id}",
                committed_journal_reference_target_id(actual)
            ));
        }
        if let Some(target_id) = committed_journal_reference_target_id(actual) {
            match load_reference_target_snapshot_for_read(workspace_id, target_type, target_id).await {
                Ok(Some((snapshot, _active))) => {
                    let current_hash = dependency_input_sha256(&snapshot);
                    if actual.target_hash_sha256.as_deref() != Some(current_hash.as_str()) {
                        problems.push(format!(
                            "journal source object {object_identity_id} committed {target_type}/{link_role} reference target hash does not match independently verified target evidence"
                        ));
                    }
                }
                Ok(None) => problems.push(format!(
                    "journal source object {object_identity_id} committed {target_type}/{link_role} reference target is missing"
                )),
                Err(error) => problems.push(format!(
                    "journal source object {object_identity_id} committed {target_type}/{link_role} reference target evidence could not be loaded: {error}"
                )),
            }
        } else {
            problems.push(format!(
                "journal source object {object_identity_id} committed {target_type}/{link_role} reference usage lineage is missing its typed target id"
            ));
        }
    }

    for ((object_identity_id, target_type, link_role), actual) in latest {
        if actual.assertion_state == "linked"
            && !expected.contains_key(&(object_identity_id, target_type.clone(), link_role.clone()))
        {
            problems.push(format!(
                "committed {target_type}/{link_role} reference usage lineage for journal source object {object_identity_id} has no independently recomputed oracle expectation"
            ));
        }
    }
    Ok(problems)
}

#[derive(db::FromRow)]
struct CommittedBankUsageRow {
    object_identity_id: Uuid,
    financial_account_id: Option<Uuid>,
    target_hash_sha256: Option<String>,
    assertion_state: String,
}

async fn validate_committed_bank_usage_links(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    expected_usage: &BTreeMap<Uuid, Uuid>,
) -> laravel::Result<Vec<String>> {
    let rows: Vec<CommittedBankUsageRow> = db::query!(
        "SELECT links.object_identity_id,
                links.financial_account_id,
                links.target_hash_sha256,
                links.assertion_state
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'usage'
           AND links.target_type = 'financial_account'
           AND links.link_role = 'financial-account-scope'
         ORDER BY links.object_identity_id ASC, links.link_version ASC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest = BTreeMap::<Uuid, CommittedBankUsageRow>::new();
    for row in rows {
        latest.insert(row.object_identity_id, row);
    }
    let mut problems = Vec::new();
    for (object_identity_id, expected_financial_account_id) in expected_usage {
        let Some(actual) = latest.get(object_identity_id) else {
            problems.push(format!(
                "bank source object {object_identity_id} is missing committed financial-account usage lineage"
            ));
            continue;
        };
        if actual.assertion_state != "linked" {
            problems.push(format!(
                "bank source object {object_identity_id} financial-account usage lineage is retracted"
            ));
            continue;
        }
        if actual.financial_account_id != Some(*expected_financial_account_id) {
            problems.push(format!(
                "bank source object {object_identity_id} committed financial-account usage target {:?} does not match the independent immutable mapping oracle target {expected_financial_account_id}",
                actual.financial_account_id
            ));
        }
        if let Some(financial_account_id) = actual.financial_account_id {
            match load_reference_target_snapshot_for_read(workspace_id, "financial_account", financial_account_id).await {
                Ok(Some((snapshot, _active))) => {
                    let current_hash = dependency_input_sha256(&snapshot);
                    if actual.target_hash_sha256.as_deref() != Some(current_hash.as_str()) {
                        problems.push(format!(
                            "bank source object {object_identity_id} committed financial-account usage target hash does not match independently verified target evidence"
                        ));
                    }
                }
                Ok(None) => problems.push(format!(
                    "bank source object {object_identity_id} committed financial-account usage target is missing"
                )),
                Err(error) => problems.push(format!(
                    "bank source object {object_identity_id} committed financial-account usage target evidence could not be loaded: {error}"
                )),
            }
        } else {
            problems.push(format!(
                "bank source object {object_identity_id} committed financial-account usage lineage is missing its typed target id"
            ));
        }
    }
    for (object_identity_id, actual) in latest {
        if actual.assertion_state == "linked" && !expected_usage.contains_key(&object_identity_id) {
            problems.push(format!(
                "committed financial-account usage lineage for source object {object_identity_id} has no usable immutable bank-row oracle evidence"
            ));
        }
    }
    Ok(problems)
}

#[derive(db::FromRow)]
struct ReferenceTargetLinkHashRow {
    object_identity_id: Uuid,
    target_type: String,
    link_role: String,
    target_id: Uuid,
    target_hash_sha256: String,
}

async fn validate_reference_target_integrity(workspace_id: Uuid, root_batch_id: Uuid) -> laravel::Result<Vec<String>> {
    let rows: Vec<ReferenceTargetLinkHashRow> = db::query!(
        "SELECT links.object_identity_id,
                links.target_type,
                links.link_role,
                COALESCE(links.account_id, links.party_id, links.tax_code_id, links.dimension_id, links.financial_account_id) AS target_id,
                links.target_hash_sha256
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type IN ('account', 'party', 'tax_code', 'dimension', 'financial_account')
           AND links.assertion_state = 'linked'
           AND links.target_hash_sha256 IS NOT NULL
         ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_role ASC, links.link_version ASC"
    )
    .select_as()
    .await?;
    let mut latest_links = BTreeMap::<(Uuid, String, String), ReferenceTargetLinkHashRow>::new();
    for row in rows {
        latest_links.insert(
            (row.object_identity_id, row.target_type.clone(), row.link_role.clone()),
            row,
        );
    }
    let mut hashes_by_target = BTreeMap::<(String, Uuid), BTreeSet<String>>::new();
    for row in latest_links.into_values() {
        hashes_by_target
            .entry((row.target_type, row.target_id))
            .or_default()
            .insert(row.target_hash_sha256);
    }
    let mut problems = Vec::new();
    for ((target_type, target_id), hashes) in hashes_by_target {
        if hashes.len() > 1 {
            problems.push(format!(
                "reference target {target_type}:{target_id} has conflicting immutable target-hash evidence across migration lineage"
            ));
        }
        let Some(expected_hash) = hashes.iter().next().cloned() else {
            continue;
        };
        let Some((snapshot, active)) =
            load_reference_target_snapshot_for_read(workspace_id, &target_type, target_id).await?
        else {
            problems.push(format!(
                "reference target {target_type}:{target_id} is missing while migration lineage still links it"
            ));
            continue;
        };
        if !active {
            problems.push(format!(
                "reference target {target_type}:{target_id} is inactive while migration lineage still links it"
            ));
        }
        let actual_hash = dependency_input_sha256(&snapshot);
        if actual_hash != expected_hash {
            problems.push(format!(
                "reference target {target_type}:{target_id} mutable attributes no longer match immutable migration target-hash evidence"
            ));
        }
    }
    Ok(problems)
}

#[derive(db::FromRow)]
struct BankOwnershipLinkRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    target_type: String,
    ingestion_envelope_id: Option<Uuid>,
    ingestion_item_id: Option<Uuid>,
    target_hash_sha256: Option<String>,
    action: String,
    assertion_state: String,
    operation_id: Option<Uuid>,
    operation_batch_id: Option<Uuid>,
    operation_type: Option<String>,
}

#[derive(db::FromRow)]
struct BankItemEvidenceRow {
    id: Uuid,
    amount: Decimal,
    currency_code: String,
    dedupe_hash: String,
    description: String,
    description_normalized: String,
    direction: String,
    envelope_id: Uuid,
    external_line_id: Option<String>,
    payee_name: Option<String>,
    payee_normalized: Option<String>,
    reference: Option<String>,
    reference_normalized: Option<String>,
    row_index: i32,
    strong_reference: Option<String>,
    transaction_date: Date,
    raw_payload: Option<Value>,
    ingestion_state: String,
    commit_state: String,
}

#[derive(db::FromRow)]
struct BankEnvelopeEvidenceRow {
    id: Uuid,
    external_object_id: Option<String>,
    financial_account_id: Option<Uuid>,
    ingestion_idempotency_key: String,
    normalization_version: Option<String>,
    normalized_payload_sha256: Option<String>,
    parser_version: Option<String>,
    payload_sha256: String,
    source_channel: String,
    source_key: String,
    target_kind: String,
    filename: Option<String>,
    ingestion_state: String,
}

fn bank_item_target_evidence(row: &BankItemEvidenceRow) -> IngestionItemTargetEvidence {
    IngestionItemTargetEvidence {
        amount: row.amount.clone(),
        currency_code: row.currency_code.clone(),
        dedupe_hash: row.dedupe_hash.clone(),
        description: row.description.clone(),
        description_normalized: row.description_normalized.clone(),
        direction: row.direction.clone(),
        envelope_id: row.envelope_id,
        external_line_id: row.external_line_id.clone(),
        id: row.id,
        payee_name: row.payee_name.clone(),
        reference: row.reference.clone(),
        row_index: row.row_index,
        strong_reference: row.strong_reference.clone(),
        transaction_date: row.transaction_date,
    }
}

fn bank_envelope_target_evidence(row: &BankEnvelopeEvidenceRow) -> IngestionEnvelopeTargetEvidence {
    IngestionEnvelopeTargetEvidence {
        external_object_id: row.external_object_id.clone(),
        financial_account_id: row.financial_account_id,
        id: row.id,
        ingestion_idempotency_key: row.ingestion_idempotency_key.clone(),
        normalization_version: row.normalization_version.clone(),
        normalized_payload_sha256: row.normalized_payload_sha256.clone(),
        parser_version: row.parser_version.clone(),
        payload_sha256: row.payload_sha256.clone(),
        source_channel: row.source_channel.clone(),
        source_key: row.source_key.clone(),
        target_kind: row.target_kind.clone(),
    }
}

async fn load_bank_object_version(
    workspace_id: Uuid,
    migration_object_id: Uuid,
) -> laravel::Result<Option<BankObjectRow>> {
    db::query!(
        "SELECT states.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                identities.source_object_identity_key,
                identities.identity_basis,
                objects.payload_sha256,
                objects.object_dedupe_sha256,
                objects.canonical_payload_json,
                objects.raw_artifact_id,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition
         FROM migration_objects objects
         JOIN migration_object_identities identities
           ON identities.workspace_id = objects.workspace_id
          AND identities.id = objects.object_identity_id
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
         WHERE objects.workspace_id = {workspace_id}
           AND objects.id = {migration_object_id}
           AND objects.source_object_type = 'bank_transaction'"
    )
    .select_one_as()
    .await
}

fn json_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn compare_bank_generated_item(
    row: &BankItemEvidenceRow,
    plan: &crate::migration::bank_staging::StagedRowPlan,
    object_identity_id: Uuid,
    batch_id: Uuid,
) -> Vec<String> {
    let mut mismatches = Vec::new();
    if row.row_index != 0 {
        mismatches.push(format!("row_index expected 0 but committed item has {}", row.row_index));
    }
    if row.external_line_id.as_deref() != Some(plan.external_line_id.as_str()) {
        mismatches.push("external_line_id does not match immutable source line identity".to_string());
    }
    if row.transaction_date != plan.transaction_date {
        mismatches.push(format!(
            "transaction_date expected {} but committed item has {}",
            plan.transaction_date, row.transaction_date
        ));
    }
    for (label, actual, expected) in [
        ("description", row.description.as_str(), plan.description.as_str()),
        (
            "description_normalized",
            row.description_normalized.as_str(),
            plan.description_normalized.as_str(),
        ),
        ("currency_code", row.currency_code.as_str(), plan.currency_code.as_str()),
        ("direction", row.direction.as_str(), plan.direction.as_str()),
        ("dedupe_hash", row.dedupe_hash.as_str(), plan.dedupe_hash.as_str()),
    ] {
        if actual != expected {
            mismatches.push(format!("{label} does not match exact immutable source evidence"));
        }
    }
    for (label, actual, expected) in [
        ("reference", row.reference.as_deref(), plan.reference.as_deref()),
        (
            "reference_normalized",
            row.reference_normalized.as_deref(),
            plan.reference_normalized.as_deref(),
        ),
        (
            "strong_reference",
            row.strong_reference.as_deref(),
            plan.strong_reference.as_deref(),
        ),
        ("payee_name", row.payee_name.as_deref(), plan.payee_name.as_deref()),
        (
            "payee_normalized",
            row.payee_normalized.as_deref(),
            plan.payee_normalized.as_deref(),
        ),
    ] {
        if actual != expected {
            mismatches.push(format!("{label} does not match exact immutable source evidence"));
        }
    }
    if row.amount.round(MONEY_SCALE) != plan.amount.round(MONEY_SCALE) {
        mismatches.push(format!(
            "amount expected exact scale-8 {} but committed item has {}",
            decimal_string(&plan.amount),
            decimal_string(&row.amount)
        ));
    }
    if row.ingestion_state != "normalized" {
        mismatches.push(format!(
            "ingestion_state expected normalized but committed item is {}",
            row.ingestion_state
        ));
    }
    if row.commit_state != "not_ready" {
        mismatches.push(format!(
            "commit_state expected not_ready but committed item is {}",
            row.commit_state
        ));
    }
    let raw_payload = row.raw_payload.clone().unwrap_or_else(|| json!({}));
    let migration = &raw_payload["migration"];
    if json_text(&migration["batch_id"]) != Some(batch_id.to_string()) {
        mismatches
            .push("raw payload batch_id does not bind the committed item to the immutable staging batch".to_string());
    }
    for (label, key, expected) in [
        (
            "migration_object_id",
            "migration_object_id",
            plan.migration_object_id.to_string(),
        ),
        (
            "object_identity_id",
            "object_identity_id",
            object_identity_id.to_string(),
        ),
        (
            "object_dedupe_sha256",
            "object_dedupe_sha256",
            plan.object_dedupe_sha256.clone(),
        ),
        ("payload_sha256", "payload_sha256", plan.payload_sha256.clone()),
        (
            "source_object_identity_key",
            "source_object_identity_key",
            plan.source_object_identity_key.clone(),
        ),
        ("identity_basis", "identity_basis", String::new()),
    ] {
        if label == "identity_basis" {
            if json_text(&raw_payload["identity_basis"]) != Some(plan.identity_basis.clone()) {
                mismatches.push(
                    "raw payload identity_basis does not match immutable source object identity evidence".to_string(),
                );
            }
            continue;
        }
        if json_text(&migration[key]) != Some(expected) {
            mismatches.push(format!(
                "raw payload {label} does not bind the committed item to the immutable source object version"
            ));
        }
    }
    if migration["object_version_number"].as_i64() != Some(i64::from(plan.object_version_number)) {
        mismatches.push(
            "raw payload object_version_number does not bind the committed item to the immutable source object version"
                .to_string(),
        );
    }
    let expected_raw_artifact = plan.raw_artifact_id.map(|id| id.to_string());
    if json_text(&migration["raw_artifact_id"]) != expected_raw_artifact {
        mismatches.push("raw payload raw_artifact_id does not match immutable source artifact lineage".to_string());
    }
    if raw_payload["source"] != plan.canonical_payload_json["source"] {
        mismatches.push(
            "raw payload source location evidence does not match the immutable canonical source object".to_string(),
        );
    }
    mismatches
}

fn compare_bank_generated_envelope(
    row: &BankEnvelopeEvidenceRow,
    plan: &crate::migration::bank_staging::StagedRowPlan,
    batch_id: Uuid,
) -> Vec<String> {
    let mut mismatches = Vec::new();
    if row.financial_account_id != Some(plan.financial_account_id) {
        mismatches.push(
            "financial_account_id does not match the independently resolved approved financial-account oracle"
                .to_string(),
        );
    }
    if row.external_object_id.as_deref() != Some(plan.external_line_id.as_str()) {
        mismatches.push("external_object_id does not match immutable source line identity".to_string());
    }
    if row.payload_sha256 != plan.payload_sha256 {
        mismatches.push("payload_sha256 does not match immutable source object bytes".to_string());
    }
    if row.normalized_payload_sha256.as_deref() != Some(plan.normalized_payload_sha256.as_str()) {
        mismatches.push(
            "normalized_payload_sha256 does not match independently recomputed staging normalization".to_string(),
        );
    }
    if row.filename != plan.source_filename {
        mismatches.push("filename does not match immutable source member evidence".to_string());
    }
    let expected_parser = plan.canonical_payload_json["parser_version"]
        .as_str()
        .map(str::to_string);
    if row.parser_version != expected_parser {
        mismatches.push("parser_version does not match immutable source parser evidence".to_string());
    }
    if row.normalization_version.as_deref() != Some(crate::migration::bank_staging::BANK_STAGING_VERSION) {
        mismatches.push("normalization_version does not match the exact migration staging rule version".to_string());
    }
    if row.source_channel != "connector" || row.target_kind != "ledger_transaction_candidate" {
        mismatches
            .push("source_channel/target_kind do not match generated migration bank staging semantics".to_string());
    }
    if row.ingestion_state != "normalized" {
        mismatches.push(format!(
            "ingestion_state expected normalized but committed envelope is {}",
            row.ingestion_state
        ));
    }
    let expected_ingestion_key = format!(
        "migration-bank-staging:{batch_id}:{}:{}:{}",
        plan.source_object_identity_key, plan.object_version_number, plan.payload_sha256
    );
    let expected_source_key = format!(
        "quickbooks-migration-bank:{batch_id}:{}:{}:{}",
        plan.source_object_identity_key, plan.object_version_number, plan.payload_sha256
    );
    if row.ingestion_idempotency_key != expected_ingestion_key {
        mismatches.push("ingestion_idempotency_key does not bind the exact immutable object version".to_string());
    }
    if row.source_key != expected_source_key {
        mismatches.push("source_key does not bind the exact immutable object version".to_string());
    }
    mismatches
}

async fn validate_bank_object_item_lineage(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    rows: &[SourceObjectRow],
    oracle: &VerificationOracle,
) -> laravel::Result<Vec<String>> {
    let mut problems = Vec::new();
    let expected_object_ids = rows
        .iter()
        .filter(|row| row.source_object_type == "bank_transaction" && row.usable())
        .map(|row| row.object_identity_id)
        .collect::<BTreeSet<_>>();
    if expected_object_ids.is_empty() {
        return Ok(problems);
    }
    let staging_candidates = oracle
        .financial_candidates
        .iter()
        .filter_map(|candidate| {
            Some(FinancialAccountCandidate {
                financial_account_id: candidate.financial_account_id,
                ledger_account_id: candidate.ledger_account_id?,
                currency_code: candidate.currency_code.clone()?,
                // This hash authorizes staging-time revalidation only; it is not an input to any
                // generated item/envelope hash compared here.
                ownership_target_hash_sha256: String::new(),
                keys: candidate.keys.clone(),
            })
        })
        .collect::<Vec<_>>();
    if staging_candidates.len() != oracle.financial_candidates.len() {
        problems.push(
            "approved financial-account oracle is missing live ledger/currency evidence needed to recompute exact bank staging effects"
                .to_string(),
        );
    }

    let link_rows: Vec<BankOwnershipLinkRow> = db::query!(
        "SELECT links.object_identity_id,
                links.migration_object_id,
                links.target_type,
                links.ingestion_envelope_id,
                links.ingestion_item_id,
                links.target_hash_sha256,
                links.action,
                links.assertion_state,
                links.operation_id,
                operations.batch_id AS operation_batch_id,
                operations.operation_type
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         LEFT JOIN migration_operations operations
           ON operations.workspace_id = links.workspace_id
          AND operations.id = links.operation_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.link_role = 'primary'
           AND links.target_type IN ('ingestion_envelope', 'ingestion_item')
         ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut latest = BTreeMap::<(Uuid, String), BankOwnershipLinkRow>::new();
    for row in link_rows {
        latest
            .entry((row.object_identity_id, row.target_type.clone()))
            .or_insert(row);
    }

    let item_rows: Vec<BankItemEvidenceRow> = db::query!(
        "SELECT id, amount, currency_code, dedupe_hash, description, description_normalized, direction,
                envelope_id, external_line_id, payee_name, payee_normalized, reference, reference_normalized,
                row_index, strong_reference, transaction_date, raw_payload, ingestion_state, commit_state
         FROM ingestion_items
         WHERE workspace_id = {workspace_id}
           AND id IN (
               SELECT links.ingestion_item_id
               FROM migration_target_links links
               JOIN migration_object_identities identities
                 ON identities.workspace_id = links.workspace_id
                AND identities.id = links.object_identity_id
               WHERE links.workspace_id = {workspace_id}
                 AND identities.root_batch_id = {root_batch_id}
                 AND links.link_kind = 'ownership'
                 AND links.target_type = 'ingestion_item'
                 AND links.ingestion_item_id IS NOT NULL
           )"
    )
    .select_as()
    .await?;
    let items = item_rows
        .into_iter()
        .map(|row| (row.id, row))
        .collect::<BTreeMap<_, _>>();
    let envelope_rows: Vec<BankEnvelopeEvidenceRow> = db::query!(
        "SELECT id, external_object_id, financial_account_id, ingestion_idempotency_key, normalization_version,
                normalized_payload_sha256, parser_version, payload_sha256, source_channel, source_key, target_kind,
                filename, ingestion_state
         FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id}
           AND id IN (
               SELECT links.ingestion_envelope_id
               FROM migration_target_links links
               JOIN migration_object_identities identities
                 ON identities.workspace_id = links.workspace_id
                AND identities.id = links.object_identity_id
               WHERE links.workspace_id = {workspace_id}
                 AND identities.root_batch_id = {root_batch_id}
                 AND links.link_kind = 'ownership'
                 AND links.target_type = 'ingestion_envelope'
                 AND links.ingestion_envelope_id IS NOT NULL
           )"
    )
    .select_as()
    .await?;
    let envelopes = envelope_rows
        .into_iter()
        .map(|row| (row.id, row))
        .collect::<BTreeMap<_, _>>();

    for ((object_identity_id, target_type), link) in &latest {
        if link.assertion_state == "linked" && !expected_object_ids.contains(object_identity_id) {
            problems.push(format!(
                "generated {target_type} ownership lineage exists for source object {object_identity_id}, which is not a usable immutable bank transaction in the verification oracle"
            ));
        }
    }

    for object_identity_id in expected_object_ids {
        for target_type in ["ingestion_envelope", "ingestion_item"] {
            let key = (object_identity_id, target_type.to_string());
            let Some(link) = latest.get(&key) else {
                problems.push(format!(
                    "bank source object {object_identity_id} is missing generated {target_type} ownership lineage"
                ));
                continue;
            };
            if link.assertion_state != "linked" {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} ownership lineage is retracted"
                ));
                continue;
            }
            if link.action != "created" {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} ownership action {} is not the migration-generated creation lineage",
                    link.action
                ));
            }
            let Some(source_version) = load_bank_object_version(workspace_id, link.migration_object_id).await? else {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} lineage references missing immutable object version {}",
                    link.migration_object_id
                ));
                continue;
            };
            if source_version.object_identity_id != object_identity_id {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} lineage binds object version {} belonging to a different object identity",
                    link.migration_object_id
                ));
                continue;
            }
            let Some(staging_batch_id) = link.operation_batch_id else {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} lineage does not resolve its staging operation batch"
                ));
                continue;
            };
            if !matches!(
                link.operation_type.as_deref(),
                Some("stage_bank_transactions" | "remediate_committed_staging")
            ) {
                problems.push(format!(
                    "bank source object {object_identity_id} generated {target_type} lineage does not bind a bank-transaction staging or corrective remediation operation"
                ));
            }
            let plan = match materialize_row(workspace_id, staging_batch_id, &source_version, &staging_candidates) {
                Ok(plan) => plan,
                Err(error) => {
                    problems.push(format!(
                        "bank source object {object_identity_id} immutable object version {} cannot be recomputed into exact staging evidence: {error}",
                        link.migration_object_id
                    ));
                    continue;
                }
            };
            if target_type == "ingestion_item" {
                let Some(item_id) = link.ingestion_item_id else {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion-item lineage is missing its typed target id"
                    ));
                    continue;
                };
                let Some(item) = items.get(&item_id) else {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion item {item_id} is missing"
                    ));
                    continue;
                };
                let actual_hash = item_target_hash_evidence(&bank_item_target_evidence(item));
                if link.target_hash_sha256.as_deref() != Some(actual_hash.as_str()) {
                    problems.push(format!(
                        "bank source object {object_identity_id} ingestion-item ownership target hash does not match the committed item's exact generated state"
                    ));
                }
                for mismatch in compare_bank_generated_item(item, &plan, object_identity_id, staging_batch_id) {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion item {item_id} mismatch: {mismatch}"
                    ));
                }
            } else {
                let Some(envelope_id) = link.ingestion_envelope_id else {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion-envelope lineage is missing its typed target id"
                    ));
                    continue;
                };
                let Some(envelope) = envelopes.get(&envelope_id) else {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion envelope {envelope_id} is missing"
                    ));
                    continue;
                };
                let actual_hash = envelope_target_hash_evidence(&bank_envelope_target_evidence(envelope));
                if link.target_hash_sha256.as_deref() != Some(actual_hash.as_str()) {
                    problems.push(format!(
                        "bank source object {object_identity_id} ingestion-envelope ownership target hash does not match the committed envelope's exact generated state"
                    ));
                }
                for mismatch in compare_bank_generated_envelope(envelope, &plan, staging_batch_id) {
                    problems.push(format!(
                        "bank source object {object_identity_id} generated ingestion envelope {envelope_id} mismatch: {mismatch}"
                    ));
                }
            }
        }
        if let (Some(item_link), Some(envelope_link)) = (
            latest.get(&(object_identity_id, "ingestion_item".to_string())),
            latest.get(&(object_identity_id, "ingestion_envelope".to_string())),
        ) {
            if item_link.assertion_state == "linked"
                && envelope_link.assertion_state == "linked"
                && item_link.migration_object_id != envelope_link.migration_object_id
            {
                problems.push(format!(
                    "bank source object {object_identity_id} generated ingestion item and envelope bind different immutable object versions"
                ));
            }
            if item_link.assertion_state == "linked"
                && envelope_link.assertion_state == "linked"
                && item_link.operation_id != envelope_link.operation_id
            {
                problems.push(format!(
                    "bank source object {object_identity_id} generated ingestion item and envelope were not produced by the same staging operation"
                ));
            }
        }
        let item_envelope_consistent = match (
            latest.get(&(object_identity_id, "ingestion_item".to_string())),
            latest.get(&(object_identity_id, "ingestion_envelope".to_string())),
        ) {
            (Some(item_link), Some(envelope_link))
                if item_link.assertion_state == "linked" && envelope_link.assertion_state == "linked" =>
            {
                match (item_link.ingestion_item_id, envelope_link.ingestion_envelope_id) {
                    (Some(item_id), Some(envelope_id)) => items
                        .get(&item_id)
                        .map(|item| item.envelope_id == envelope_id)
                        .unwrap_or(false),
                    _ => false,
                }
            }
            _ => true,
        };
        if !item_envelope_consistent {
            problems.push(format!(
                "bank source object {object_identity_id} generated ingestion item is not owned by its generated ingestion envelope"
            ));
        }
    }
    Ok(problems)
}

#[derive(db::FromRow, Clone)]
struct BankRemediationArtifactLinkRow {
    object_identity_id: Uuid,
    link_version: i32,
    assertion_state: String,
    target_hash_sha256: Option<String>,
    operation_id: Option<Uuid>,
    operation_type: Option<String>,
    operation_batch_kind: Option<String>,
    operation_batch_root_id: Option<Uuid>,
    ingestion_envelope_id: Option<Uuid>,
    ingestion_item_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct BankRemediationItemRow {
    id: Uuid,
    envelope_id: Uuid,
    review_state: String,
    commit_state: String,
    ingestion_state: String,
    amount: Decimal,
    currency_code: String,
    dedupe_hash: String,
    description: String,
    description_normalized: String,
    direction: String,
    external_line_id: Option<String>,
    payee_name: Option<String>,
    reference: Option<String>,
    row_index: i32,
    strong_reference: Option<String>,
    transaction_date: Date,
}

#[derive(db::FromRow)]
struct BankRemediationEnvelopeRow {
    id: Uuid,
    external_object_id: Option<String>,
    financial_account_id: Option<Uuid>,
    ingestion_idempotency_key: String,
    normalization_version: Option<String>,
    normalized_payload_sha256: Option<String>,
    parser_version: Option<String>,
    payload_sha256: String,
    source_channel: String,
    source_key: String,
    target_kind: String,
}

async fn inspect_remediation_bank_artifacts(workspace_id: Uuid, root_batch_id: Uuid) -> laravel::Result<Vec<String>> {
    let rows: Vec<BankRemediationArtifactLinkRow> = db::query!(
        "SELECT links.object_identity_id,
                links.link_version,
                links.assertion_state,
                links.target_hash_sha256,
                links.operation_id,
                operations.operation_type,
                operation_batches.batch_kind AS operation_batch_kind,
                operation_batches.root_batch_id AS operation_batch_root_id,
                links.ingestion_envelope_id,
                links.ingestion_item_id
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         LEFT JOIN migration_operations operations
           ON operations.workspace_id = links.workspace_id
          AND operations.id = links.operation_id
         LEFT JOIN migration_batches operation_batches
           ON operation_batches.workspace_id = operations.workspace_id
          AND operation_batches.id = operations.batch_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'evidence'
           AND ((links.target_type = 'ingestion_item' AND links.link_role = 'remediated_ingestion_item')
                OR (links.target_type = 'ingestion_envelope' AND links.link_role = 'remediated_ingestion_envelope'))
         ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut versions_by_object_type = BTreeMap::<(Uuid, String), Vec<i32>>::new();
    let mut cycles = BTreeMap::<(Uuid, Option<Uuid>), BTreeMap<String, BankRemediationArtifactLinkRow>>::new();
    let mut duplicate_cycle_types = Vec::new();
    for row in rows {
        let target_type = if row.ingestion_item_id.is_some() {
            "ingestion_item".to_string()
        } else {
            "ingestion_envelope".to_string()
        };
        versions_by_object_type
            .entry((row.object_identity_id, target_type.clone()))
            .or_default()
            .push(row.link_version);
        let key = (row.object_identity_id, row.operation_id);
        if cycles.entry(key).or_default().insert(target_type, row).is_some() {
            duplicate_cycle_types.push(key);
        }
    }

    let mut artifact_objects_by_operation = BTreeMap::<Uuid, BTreeSet<Uuid>>::new();
    let mut problems = Vec::new();
    for key in duplicate_cycle_types {
        problems.push(format!(
            "corrective bank artifact lineage for source object {} contains duplicate target evidence in one remediation operation",
            key.0
        ));
    }
    for ((object_identity_id, target_type), mut versions) in versions_by_object_type {
        versions.sort_unstable();
        let contiguous = (1..=versions.len() as i32).collect::<Vec<_>>();
        if versions != contiguous {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} target {target_type} is not a contiguous versioned remediation chain"
            ));
        }
    }
    for ((object_identity_id, _cycle_operation), links) in cycles {
        if let Some(operation_id) = links.get("ingestion_item").and_then(|link| link.operation_id) {
            artifact_objects_by_operation
                .entry(operation_id)
                .or_default()
                .insert(object_identity_id);
        }
        let Some(item_link) = links.get("ingestion_item") else {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} is missing remediated ingestion-item evidence"
            ));
            continue;
        };
        let Some(envelope_link) = links.get("ingestion_envelope") else {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} is missing remediated ingestion-envelope evidence"
            ));
            continue;
        };
        if item_link.assertion_state != "linked" || envelope_link.assertion_state != "linked" {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} is retracted"
            ));
        }
        if item_link.operation_id != envelope_link.operation_id
            || item_link.operation_type.as_deref() != Some("remediate_committed_staging")
            || envelope_link.operation_type.as_deref() != Some("remediate_committed_staging")
        {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} does not bind one corrective staging remediation operation"
            ));
        }
        if item_link.operation_batch_kind.as_deref() != Some("corrective_remediation")
            || item_link.operation_batch_root_id != Some(root_batch_id)
        {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} does not belong to a corrective child in the verified root chain"
            ));
        }
        let (Some(item_id), Some(envelope_id)) = (item_link.ingestion_item_id, envelope_link.ingestion_envelope_id)
        else {
            problems.push(format!(
                "corrective bank artifact lineage for source object {object_identity_id} is missing typed ingestion targets"
            ));
            continue;
        };
        let item: Option<BankRemediationItemRow> = db::query!(
            "SELECT id, envelope_id, review_state, commit_state, ingestion_state, amount, currency_code,
                    dedupe_hash, description, description_normalized, direction, external_line_id,
                    payee_name, reference, row_index, strong_reference, transaction_date
             FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .select_one_as()
        .await?;
        let Some(item) = item else {
            problems.push(format!("corrective remediated ingestion item {item_id} is missing"));
            continue;
        };
        let envelope: Option<BankRemediationEnvelopeRow> = db::query!(
            "SELECT id, external_object_id, financial_account_id, ingestion_idempotency_key, normalization_version,
                    normalized_payload_sha256, parser_version, payload_sha256, source_channel, source_key, target_kind
             FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            problems.push(format!(
                "corrective remediated ingestion envelope {envelope_id} is missing"
            ));
            continue;
        };
        if item.envelope_id != envelope_id {
            problems.push(format!(
                "corrective remediated ingestion item {item_id} is not owned by its evidenced envelope {envelope_id}"
            ));
        }
        if item.review_state != "rejected" || item.commit_state != "commit_not_applicable" {
            problems.push(format!(
                "corrective remediated ingestion item {item_id} is not rejected and non-committable through the ordinary ingestion lifecycle"
            ));
        }
        if item.ingestion_state != "normalized" {
            problems.push(format!(
                "corrective remediated ingestion item {item_id} does not preserve its original normalized staging-state evidence"
            ));
        }
        let item_hash = item_target_hash_evidence(&IngestionItemTargetEvidence {
            amount: item.amount.clone(),
            currency_code: item.currency_code.clone(),
            dedupe_hash: item.dedupe_hash.clone(),
            description: item.description.clone(),
            description_normalized: item.description_normalized.clone(),
            direction: item.direction.clone(),
            envelope_id: item.envelope_id,
            external_line_id: item.external_line_id.clone(),
            id: item.id,
            payee_name: item.payee_name.clone(),
            reference: item.reference.clone(),
            row_index: item.row_index,
            strong_reference: item.strong_reference.clone(),
            transaction_date: item.transaction_date,
        });
        if item_link.target_hash_sha256.as_deref() != Some(item_hash.as_str()) {
            problems.push(format!(
                "corrective remediated ingestion-item evidence for source object {object_identity_id} does not match exact current item state"
            ));
        }
        let envelope_hash = envelope_target_hash_evidence(&IngestionEnvelopeTargetEvidence {
            external_object_id: envelope.external_object_id.clone(),
            financial_account_id: envelope.financial_account_id,
            id: envelope.id,
            ingestion_idempotency_key: envelope.ingestion_idempotency_key.clone(),
            normalization_version: envelope.normalization_version.clone(),
            normalized_payload_sha256: envelope.normalized_payload_sha256.clone(),
            parser_version: envelope.parser_version.clone(),
            payload_sha256: envelope.payload_sha256.clone(),
            source_channel: envelope.source_channel.clone(),
            source_key: envelope.source_key.clone(),
            target_kind: envelope.target_kind.clone(),
        });
        if envelope_link.target_hash_sha256.as_deref() != Some(envelope_hash.as_str()) {
            problems.push(format!(
                "corrective remediated ingestion-envelope evidence for source object {object_identity_id} does not match exact current envelope state"
            ));
        }
        for (target_type, target_id) in [("ingestion_item", item_id), ("ingestion_envelope", envelope_id)] {
            let active_ownership: i64 = db::query!(
                "SELECT COUNT(*)::bigint
                 FROM migration_target_links links
                 JOIN migration_object_identities identities
                   ON identities.workspace_id = links.workspace_id
                  AND identities.id = links.object_identity_id
                 WHERE links.workspace_id = {workspace_id}
                   AND identities.root_batch_id = {root_batch_id}
                   AND links.link_kind = 'ownership'
                   AND links.target_type = {target_type}
                   AND links.link_role = 'primary'
                   AND links.assertion_state = 'linked'
                   AND links.link_version = (
                       SELECT max(latest.link_version)
                       FROM migration_target_links latest
                       WHERE latest.workspace_id = links.workspace_id
                         AND latest.object_identity_id = links.object_identity_id
                         AND latest.link_kind = links.link_kind
                         AND latest.target_type = links.target_type
                         AND latest.link_role = links.link_role
                   )
                   AND (({target_type} = 'ingestion_item' AND links.ingestion_item_id = {target_id})
                        OR ({target_type} = 'ingestion_envelope' AND links.ingestion_envelope_id = {target_id}))"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            if active_ownership != 0 {
                problems.push(format!(
                    "corrective remediated {target_type} {target_id} still has active generated ownership lineage"
                ));
            }
        }
    }
    for (operation_id, artifact_object_ids) in artifact_objects_by_operation {
        let retracted_object_ids: Vec<Uuid> = db::query!(
            "SELECT DISTINCT object_identity_id
             FROM migration_target_links
             WHERE workspace_id = {workspace_id}
               AND operation_id = {operation_id}
               AND assertion_state = 'retracted_error'
             ORDER BY object_identity_id ASC"
        )
        .select_as()
        .await?;
        if artifact_object_ids != retracted_object_ids.into_iter().collect::<BTreeSet<_>>() {
            problems.push(format!(
                "corrective bank artifact evidence for operation {operation_id} does not cover exactly the source objects whose generated lineage it retracted"
            ));
        }
    }
    Ok(problems)
}

async fn load_bank_evidence(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    rows: &[SourceObjectRow],
    oracle: &VerificationOracle,
) -> laravel::Result<(
    BTreeMap<Uuid, BankAmounts>,
    BTreeMap<Uuid, BankAmounts>,
    Vec<String>,
    BTreeMap<Uuid, Uuid>,
)> {
    let mut problems = inspect_remediation_bank_artifacts(workspace_id, root_batch_id).await?;
    let keyed_candidates = oracle
        .financial_candidates
        .iter()
        .map(|candidate| (candidate.financial_account_id, &candidate.keys))
        .collect::<Vec<_>>();
    let mut expected = BTreeMap::<Uuid, BankAmounts>::new();
    let mut expected_usage = BTreeMap::<Uuid, Uuid>::new();
    for row in rows
        .iter()
        .filter(|row| row.source_object_type == "bank_transaction" && row.usable())
    {
        let financial_account_id = match resolve_financial_account_id_from_keys(
            &row.canonical_payload_json,
            &keyed_candidates,
        ) {
            Ok(financial_account_id) => financial_account_id,
            Err(error) => {
                problems.push(format!(
                    "bank source object {} cannot be independently scoped by immutable canonical row evidence and approved mapping decisions: {error}",
                    row.object_identity_id
                ));
                continue;
            }
        };
        let Some(raw_amount) = payload_text(&row.canonical_payload_json, &["amount"]) else {
            problems.push(format!(
                "bank source object {} is missing exact amount evidence",
                row.object_identity_id
            ));
            continue;
        };
        let amount = crate::accounting::parse_import_decimal(&raw_amount).map_err(|_| {
            unprocessable(format!(
                "bank source object {} amount is not exact decimal evidence",
                row.object_identity_id
            ))
        })?;
        let Some(direction) = payload_text(&row.canonical_payload_json, &["direction"]) else {
            problems.push(format!(
                "bank source object {} is missing direction evidence",
                row.object_identity_id
            ));
            continue;
        };
        expected_usage.insert(row.object_identity_id, financial_account_id);
        expected
            .entry(financial_account_id)
            .or_insert_with(BankAmounts::zero)
            .add(&amount, &direction);
    }

    let unlinked_bank_item_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM ingestion_items items
         JOIN ingestion_envelopes envelopes
           ON envelopes.workspace_id = items.workspace_id
          AND envelopes.id = items.envelope_id
         WHERE items.workspace_id = {workspace_id}
           AND NOT EXISTS (
               SELECT 1
               FROM migration_target_links links
               JOIN migration_object_identities identities
                 ON identities.workspace_id = links.workspace_id
                AND identities.id = links.object_identity_id
               WHERE links.workspace_id = items.workspace_id
                 AND identities.root_batch_id = {root_batch_id}
                 AND links.link_kind = 'ownership'
                 AND links.target_type = 'ingestion_item'
                 AND links.link_role = 'primary'
                 AND links.assertion_state = 'linked'
                 AND links.link_version = (
                     SELECT max(latest.link_version)
                     FROM migration_target_links latest
                     WHERE latest.workspace_id = links.workspace_id
                       AND latest.object_identity_id = links.object_identity_id
                       AND latest.link_kind = links.link_kind
                       AND latest.target_type = links.target_type
                       AND latest.link_role = links.link_role
                 )
                 AND links.ingestion_item_id = items.id
           )
           AND NOT EXISTS (
               SELECT 1
               FROM migration_target_links artifact_links
               JOIN migration_object_identities artifact_identities
                 ON artifact_identities.workspace_id = artifact_links.workspace_id
                AND artifact_identities.id = artifact_links.object_identity_id
               WHERE artifact_links.workspace_id = items.workspace_id
                 AND artifact_identities.root_batch_id = {root_batch_id}
                 AND artifact_links.link_kind = 'evidence'
                 AND artifact_links.target_type = 'ingestion_item'
                 AND artifact_links.link_role = 'remediated_ingestion_item'
                 AND artifact_links.assertion_state = 'linked'
                 AND artifact_links.ingestion_item_id = items.id
           )"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    if unlinked_bank_item_count != 0 {
        problems.push(format!(
            "workspace contains {unlinked_bank_item_count} ingestion items outside migration ownership lineage; bank staging controls cannot treat the workspace as migration-only"
        ));
    }

    let actual_rows: Vec<ActualBankRow> = db::query!(
        "SELECT links.object_identity_id,
                envelopes.financial_account_id,
                items.amount,
                items.direction
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN ingestion_items items
           ON items.workspace_id = links.workspace_id
          AND items.id = links.ingestion_item_id
         JOIN ingestion_envelopes envelopes
           ON envelopes.workspace_id = items.workspace_id
          AND envelopes.id = items.envelope_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND links.link_kind = 'ownership'
           AND links.target_type = 'ingestion_item'
           AND links.link_role = 'primary'
           AND links.assertion_state = 'linked'
           AND links.link_version = (
               SELECT max(latest.link_version)
               FROM migration_target_links latest
               WHERE latest.workspace_id = links.workspace_id
                 AND latest.object_identity_id = links.object_identity_id
                 AND latest.link_kind = links.link_kind
                 AND latest.target_type = links.target_type
                 AND latest.link_role = links.link_role
           )
         ORDER BY links.object_identity_id ASC, links.link_version DESC, links.id ASC"
    )
    .select_as()
    .await?;
    let mut seen_objects = BTreeSet::new();
    let mut actual = BTreeMap::<Uuid, BankAmounts>::new();
    for row in actual_rows {
        if !seen_objects.insert(row.object_identity_id) {
            problems.push(format!(
                "bank source object {} has duplicate ingestion-item ownership lineage",
                row.object_identity_id
            ));
        }
        actual
            .entry(row.financial_account_id)
            .or_insert_with(BankAmounts::zero)
            .add(&row.amount, &row.direction);
    }
    problems.extend(validate_bank_object_item_lineage(workspace_id, root_batch_id, rows, oracle).await?);
    Ok((expected, actual, problems, expected_usage))
}

#[derive(db::FromRow)]
struct FinancialAccountRow {
    id: Uuid,
    account_id: Uuid,
    currency_code: String,
}

fn add_final_cutover_incomplete_controls(
    batch: &BatchRow,
    period: (Option<Date>, Option<Date>),
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) {
    for (criterion, label) in [
        (
            "archive_manifest",
            "final export archive manifest completeness and hash authority",
        ),
        (
            "tax_signoff_gate",
            "tax signoff gate and accountant tax-package approval",
        ),
        (
            "cutoff_acknowledgment",
            "explicit cutoff acknowledgment and ordinary-write freeze boundary",
        ),
        (
            "runbook",
            "approved cutover runbook, rollback ownership, and operator attestation",
        ),
        (
            "authority_epoch",
            "Books-authoritative authority epoch and final flip proof",
        ),
    ] {
        push_comparison_control(
            control_specs,
            exception_specs,
            ControlSpec::unresolved(
                "custom_control",
                "batch",
                format!("cutover_criterion:{criterion}"),
                "value",
                period,
                Some(batch.functional_currency.clone()),
                None,
                None,
                None,
                None,
                json!({
                    "evaluated": false,
                    "blueprint_criterion": label,
                    "owner_lane": "PR31",
                    "truthfulness": "PR27 emits evidence-only final-cutover verification and never claims final cutover readiness",
                }),
            ),
            "final_cutover_criterion_not_evaluated",
            format!(
                "final-cutover blueprint criterion '{label}' is not evaluated by PR27; it is owned by the PR31 final-cutover lane"
            ),
        );
    }
}

async fn compute_post_commit(workspace_id: Uuid, batch: &BatchRow, kind: VerificationKind) -> Computation {
    let mut control_specs = Vec::new();
    let mut exception_specs = Vec::new();
    let rows = match load_root_chain_source_objects(workspace_id, batch.root_batch_id).await {
        Ok(rows) => rows,
        Err(error) => {
            exception_specs.push(ExceptionSpec::critical(
                "verification_source_load_failed",
                format!("immutable source evidence could not be loaded: {error}"),
                None,
                None,
                None,
            ));
            Vec::new()
        }
    };
    match validate_reference_target_integrity(workspace_id, batch.root_batch_id).await {
        Ok(problems) => {
            for problem in problems {
                exception_specs.push(ExceptionSpec::critical(
                    "reference_target_integrity_mismatch",
                    problem,
                    None,
                    None,
                    None,
                ));
            }
        }
        Err(error) => exception_specs.push(ExceptionSpec::critical(
            "reference_target_integrity_load_failed",
            format!("immutable reference-target integrity could not be verified: {error}"),
            None,
            None,
            None,
        )),
    }

    let oracle = match load_verification_oracle(workspace_id, batch).await {
        Ok(oracle) => {
            for problem in &oracle.problems {
                exception_specs.push(ExceptionSpec::critical(
                    "immutable_mapping_oracle_unresolved",
                    format!("independent immutable mapping oracle is unresolved: {problem}"),
                    None,
                    None,
                    None,
                ));
            }
            match validate_committed_reference_links(workspace_id, batch.root_batch_id, &oracle).await {
                Ok(problems) => {
                    for problem in problems {
                        exception_specs.push(ExceptionSpec::critical(
                            "reference_target_link_oracle_mismatch",
                            problem,
                            None,
                            None,
                            None,
                        ));
                    }
                }
                Err(error) => exception_specs.push(ExceptionSpec::critical(
                    "reference_target_link_oracle_load_failed",
                    format!(
                        "committed reference target links could not be compared against the immutable oracle: {error}"
                    ),
                    None,
                    None,
                    None,
                )),
            }
            Some(oracle)
        }
        Err(error) => {
            exception_specs.push(ExceptionSpec::critical(
                "immutable_mapping_oracle_load_failed",
                format!("independent immutable mapping oracle could not be constructed: {error}"),
                None,
                None,
                None,
            ));
            None
        }
    };

    let expected_journals = match oracle.as_ref() {
        Some(oracle) => match build_expected_journals(workspace_id, batch, &rows, oracle).await {
            Ok(journals) => Some(journals),
            Err(error) => {
                exception_specs.push(ExceptionSpec::critical(
                    "expected_control_recompute_failed",
                    format!(
                        "expected ledger controls could not be recomputed independently from immutable source evidence: {error}"
                    ),
                    None,
                    None,
                    None,
                ));
                None
            }
        },
        None => None,
    };
    let (remediation_artifacts, remediation_problems) =
        match inspect_remediation_journal_artifacts(workspace_id, batch.root_batch_id).await {
            Ok(result) => result,
            Err(error) => {
                exception_specs.push(ExceptionSpec::critical(
                    "corrective_journal_remediation_load_failed",
                    format!("corrective journal remediation evidence could not be independently verified: {error}"),
                    None,
                    None,
                    None,
                ));
                (RemediationJournalArtifacts::default(), Vec::new())
            }
        };
    for problem in remediation_problems {
        exception_specs.push(ExceptionSpec::critical(
            "corrective_journal_remediation_mismatch",
            problem,
            None,
            None,
            None,
        ));
    }
    let actual = match load_actual_ledger(workspace_id, batch.root_batch_id, &remediation_artifacts).await {
        Ok(actual) => Some(actual),
        Err(error) => {
            exception_specs.push(ExceptionSpec::critical(
                "actual_control_load_failed",
                format!("committed ledger controls could not be loaded for verification: {error}"),
                None,
                None,
                None,
            ));
            None
        }
    };
    let account_rows: Vec<AccountInfoRow> = match db::query!(
        "SELECT id, account_number, account_type, normal_balance
         FROM accounts WHERE workspace_id = {workspace_id} ORDER BY account_number ASC"
    )
    .select_as()
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            exception_specs.push(ExceptionSpec::critical(
                "account_control_load_failed",
                format!("account metadata for verification controls could not be loaded: {error}"),
                None,
                None,
                None,
            ));
            Vec::new()
        }
    };
    let accounts = account_rows
        .iter()
        .map(|row| (row.id, row.clone()))
        .collect::<BTreeMap<_, _>>();

    if let Some(actual) = &actual {
        if actual.nonmigration_header_count != 0 {
            exception_specs.push(ExceptionSpec::critical(
                "non_migration_journal_effect",
                format!(
                    "workspace contains {} journal headers outside migration target lineage; migration verification cannot treat the ledger as an empty-workspace migration result",
                    actual.nonmigration_header_count
                ),
                None,
                None,
                None,
            ));
        }
        if actual.draft_header_count != 0 {
            exception_specs.push(ExceptionSpec::critical(
                "draft_journal_effect",
                format!(
                    "workspace contains {} draft journal headers after migration commit; migration journals must be terminally posted or voided",
                    actual.draft_header_count
                ),
                None,
                None,
                None,
            ));
        }
    }

    let mut period = (Some(batch.cutoff_date), Some(batch.cutoff_date));
    if let Some(expected) = &expected_journals
        && let (Some(min_date), Some(max_date)) = (
            expected.iter().map(|journal| journal.entry_date).min(),
            expected.iter().map(|journal| journal.entry_date).max(),
        )
    {
        period = (Some(min_date), Some(max_date));
    }

    if let (Some(expected), Some(actual)) = (&expected_journals, &actual) {
        let actual_fx = match load_actual_journal_fx(workspace_id, batch.root_batch_id).await {
            Ok((actual_fx, problems)) => {
                for problem in problems {
                    exception_specs.push(ExceptionSpec::critical(
                        "journal_fx_lineage_unresolved",
                        problem,
                        None,
                        None,
                        None,
                    ));
                }
                actual_fx
            }
            Err(error) => {
                exception_specs.push(ExceptionSpec::critical(
                    "journal_fx_control_load_failed",
                    format!("committed journal FX controls could not be loaded for verification: {error}"),
                    None,
                    None,
                    None,
                ));
                BTreeMap::new()
            }
        };
        compare_journal_controls(
            expected,
            actual,
            &actual_fx,
            &accounts,
            batch,
            period,
            &mut control_specs,
            &mut exception_specs,
        );
    } else {
        let (expected_debit, expected_credit, expected_count) = expected_journals
            .as_ref()
            .map(|journals| {
                let mut debit = Decimal::from(0_i64);
                let mut credit = Decimal::from(0_i64);
                for journal in journals {
                    for line in &journal.lines {
                        debit = (&debit + &line.debit).round(MONEY_SCALE);
                        credit = (&credit + &line.credit).round(MONEY_SCALE);
                    }
                }
                (Some(debit), Some(credit), Some(journals.len() as i64))
            })
            .unwrap_or((None, None, None));
        let unresolved_reason =
            json!({"reason": "journal controls unresolved because expected or actual evidence could not be computed"});
        control_specs.push(ControlSpec::unresolved(
            "journal_count",
            "batch",
            "batch".to_string(),
            "count",
            period,
            Some(batch.functional_currency.clone()),
            None,
            None,
            expected_count,
            actual.as_ref().map(|ledger| ledger.header_count),
            unresolved_reason.clone(),
        ));
        for (measure, expected_value, actual_value) in [
            (
                "debit_total",
                expected_debit,
                actual.as_ref().map(|ledger| ledger.debit_total.clone()),
            ),
            (
                "credit_total",
                expected_credit,
                actual.as_ref().map(|ledger| ledger.credit_total.clone()),
            ),
        ] {
            control_specs.push(ControlSpec::unresolved(
                "journal_count",
                "batch",
                "batch".to_string(),
                measure,
                period,
                Some(batch.functional_currency.clone()),
                expected_value,
                actual_value,
                None,
                None,
                unresolved_reason.clone(),
            ));
        }
        for (report_kind, subject_type, measure) in [
            ("trial_balance", "batch", "net_debit"),
            ("balance_sheet", "report_total", "value"),
            ("profit_and_loss", "report_total", "value"),
            ("cash_bank_balance", "batch", "closing_balance"),
            ("tax_summary", "batch", "tax_amount"),
        ] {
            control_specs.push(ControlSpec::unresolved(
                report_kind,
                subject_type,
                "batch".to_string(),
                measure,
                period,
                Some(batch.functional_currency.clone()),
                None,
                None,
                None,
                None,
                unresolved_reason.clone(),
            ));
        }
    }

    if let Some(expected) = expected_journals.as_ref() {
        match validate_committed_journal_reference_links(workspace_id, batch.root_batch_id, expected).await {
            Ok(problems) => {
                for problem in problems {
                    exception_specs.push(ExceptionSpec::critical(
                        "journal_reference_link_oracle_mismatch",
                        problem,
                        None,
                        None,
                        None,
                    ));
                }
            }
            Err(error) => exception_specs.push(ExceptionSpec::critical(
                "journal_reference_link_oracle_load_failed",
                format!(
                    "committed journal reference usage links could not be compared against the immutable oracle: {error}"
                ),
                None,
                None,
                None,
            )),
        }
    }

    if let Some(expected) = expected_journals.as_ref() {
        match validate_committed_journal_effects(workspace_id, batch.root_batch_id, expected).await {
            Ok(problems) => {
                for problem in problems {
                    exception_specs.push(ExceptionSpec::critical(
                        "journal_effect_oracle_mismatch",
                        problem,
                        None,
                        None,
                        None,
                    ));
                }
            }
            Err(error) => exception_specs.push(ExceptionSpec::critical(
                "journal_effect_oracle_load_failed",
                format!("committed journal effects could not be compared against the immutable oracle: {error}"),
                None,
                None,
                None,
            )),
        }
    }

    if let Some(oracle) = oracle.as_ref() {
        match load_bank_evidence(workspace_id, batch.root_batch_id, &rows, oracle).await {
            Ok((expected_bank, actual_bank, problems, expected_usage)) => {
                for problem in problems {
                    exception_specs.push(ExceptionSpec::critical(
                        "bank_lineage_unresolved",
                        problem,
                        None,
                        None,
                        None,
                    ));
                }
                match validate_committed_bank_usage_links(workspace_id, batch.root_batch_id, &expected_usage).await {
                    Ok(problems) => {
                        for problem in problems {
                            exception_specs.push(ExceptionSpec::critical(
                                "bank_usage_link_oracle_mismatch",
                                problem,
                                None,
                                None,
                                None,
                            ));
                        }
                    }
                    Err(error) => exception_specs.push(ExceptionSpec::critical(
                        "bank_usage_link_oracle_load_failed",
                        format!(
                            "committed bank usage links could not be compared against the immutable oracle: {error}"
                        ),
                        None,
                        None,
                        None,
                    )),
                }
                if let Err(error) = compare_bank_controls(
                    workspace_id,
                    &expected_bank,
                    &actual_bank,
                    period,
                    batch,
                    &mut control_specs,
                    &mut exception_specs,
                )
                .await
                {
                    exception_specs.push(ExceptionSpec::critical(
                        "bank_control_load_failed",
                        format!("bank financial-account control metadata could not be loaded: {error}"),
                        None,
                        None,
                        None,
                    ));
                }
            }
            Err(error) => {
                exception_specs.push(ExceptionSpec::critical(
                    "bank_control_load_failed",
                    format!("bank staging controls could not be recomputed or loaded: {error}"),
                    None,
                    None,
                    None,
                ));
                for measure in ["count", "inflow_total", "outflow_total"] {
                    control_specs.push(ControlSpec::unresolved(
                    "bank_transaction_count",
                    "batch",
                    "batch".to_string(),
                    measure,
                    period,
                    Some(batch.functional_currency.clone()),
                    None,
                    None,
                    None,
                    None,
                    json!({"reason": "bank controls unresolved because source or staging evidence could not be loaded"}),
                ));
                }
            }
        }
    } else {
        exception_specs.push(ExceptionSpec::critical(
            "bank_control_load_failed",
            "bank staging controls could not be recomputed because the independent immutable mapping oracle is unavailable",
            None,
            None,
            None,
        ));
        for measure in ["count", "inflow_total", "outflow_total"] {
            control_specs.push(ControlSpec::unresolved(
                "bank_transaction_count",
                "batch",
                "batch".to_string(),
                measure,
                period,
                Some(batch.functional_currency.clone()),
                None,
                None,
                None,
                None,
                json!({"reason": "bank controls unresolved because the immutable mapping oracle could not be constructed"}),
            ));
        }
    }

    if let (Some(expected), Some(actual)) = (&expected_journals, &actual) {
        if let Err(error) = compare_financial_account_balance_controls(
            workspace_id,
            expected,
            actual,
            period,
            batch,
            &mut control_specs,
            &mut exception_specs,
        )
        .await
        {
            exception_specs.push(ExceptionSpec::critical(
                "cash_bank_control_load_failed",
                format!("cash/bank balance controls could not be loaded: {error}"),
                None,
                None,
                None,
            ));
        }
        if let Err(error) = compare_tax_controls(
            workspace_id,
            expected,
            actual,
            &accounts,
            period,
            batch,
            &mut control_specs,
            &mut exception_specs,
        )
        .await
        {
            exception_specs.push(ExceptionSpec::critical(
                "tax_control_load_failed",
                format!("tax controls could not be loaded: {error}"),
                None,
                None,
                None,
            ));
        }
    }

    control_specs.push(ControlSpec::not_applicable(
        "reconciliation_summary",
        "batch",
        "batch".to_string(),
        "ending_balance",
        period,
        Some(batch.functional_currency.clone()),
        json!({"reason": "QuickBooks file intake does not yet provide explicit reconciliation statement control evidence"}),
    ));

    if kind == VerificationKind::FinalCutover {
        add_final_cutover_incomplete_controls(batch, period, &mut control_specs, &mut exception_specs);
    }

    let mut unmigrated = Vec::new();
    let mut counts = BTreeMap::<(String, String), i64>::new();
    for row in &rows {
        let reason = row
            .exception_reason_code
            .clone()
            .unwrap_or_else(|| row.disposition.clone());
        if unmigrated_census_included(row) {
            *counts.entry((row.source_object_type.clone(), reason)).or_default() += 1;
        }
        if matches!(row.disposition.as_str(), "quarantined" | "unresolved")
            && !matches!(row.source_object_type.as_str(), "unsupported")
        {
            exception_specs.push(ExceptionSpec::critical(
                "source_object_unresolved",
                format!(
                    "{} source object remains {} and cannot be silently omitted from migration completeness evidence",
                    row.source_object_type, row.disposition
                ),
                None,
                Some(row.object_identity_id),
                Some(row.migration_object_id),
            ));
        }
    }
    for ((object_type, reason), count) in counts {
        unmigrated.push(json!({
            "source_object_type": object_type,
            "reason": reason,
            "count": count,
        }));
        control_specs.push(ControlSpec::not_applicable(
            "custom_control",
            "object_type",
            object_type,
            "object_count",
            period,
            Some(batch.functional_currency.clone()),
            json!({"reason": reason, "source_count": count, "completeness_census": true}),
        ));
    }

    Computation {
        control_specs,
        exception_specs,
        unmigrated_objects: json!(unmigrated),
    }
}

fn push_comparison_control(
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
    control: ControlSpec,
    reason_code: &str,
    explanation: String,
) {
    let index = control_specs.len();
    let result = control.result.clone();
    control_specs.push(control);
    if result != "matched" && result != "not_applicable" {
        exception_specs.push(ExceptionSpec::critical(
            reason_code,
            explanation,
            Some(index),
            None,
            None,
        ));
    }
}

fn month_period_containing(date: Date) -> (Date, Date) {
    let start = Date::new(date.year(), date.month(), 1).unwrap_or(date);
    let end = Date::new(date.year(), date.month(), start.days_in_month()).unwrap_or(date);
    (start, end)
}

const MAX_CONTINUOUS_CONTROL_MONTHS: i64 = 1200;

fn continuous_month_starts(first: Date, last: Date) -> Option<Vec<Date>> {
    let first_index = i64::from(first.year()) * 12 + i64::from(first.month()) - 1;
    let last_index = i64::from(last.year()) * 12 + i64::from(last.month()) - 1;
    if last_index < first_index {
        return Some(Vec::new());
    }
    let month_count = last_index - first_index + 1;
    if month_count > MAX_CONTINUOUS_CONTROL_MONTHS {
        return None;
    }
    let mut periods = Vec::with_capacity(month_count as usize);
    for month_index in first_index..=last_index {
        let year = month_index.div_euclid(12);
        let month = month_index.rem_euclid(12) + 1;
        periods.push(Date::new(i16::try_from(year).ok()?, month as i8, 1).ok()?);
    }
    Some(periods)
}

fn cumulative_amounts_by_account(
    movements: &BTreeMap<(Date, Uuid), Amounts>,
    through_period_start: Date,
) -> BTreeMap<Uuid, Amounts> {
    let mut cumulative = BTreeMap::<Uuid, Amounts>::new();
    for ((period_start, account_id), amounts) in movements {
        if *period_start <= through_period_start {
            cumulative
                .entry(*account_id)
                .or_insert_with(Amounts::zero)
                .add(&amounts.debit, &amounts.credit);
        }
    }
    cumulative
}

fn movement_amounts_by_account(
    movements: &BTreeMap<(Date, Uuid), Amounts>,
    period_start: Date,
) -> BTreeMap<Uuid, Amounts> {
    movements
        .iter()
        .filter(|((movement_period, _), _)| *movement_period == period_start)
        .map(|((_, account_id), amounts)| (*account_id, amounts.clone()))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn compare_journal_controls(
    expected: &[ExpectedJournal],
    actual: &ActualLedger,
    actual_fx: &BTreeMap<String, ActualJournalFx>,
    accounts: &BTreeMap<Uuid, AccountInfoRow>,
    batch: &BatchRow,
    period: (Option<Date>, Option<Date>),
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) {
    let mut expected_by_account = BTreeMap::<Uuid, Amounts>::new();
    let mut expected_tax = BTreeMap::<(Uuid, Uuid), Amounts>::new();
    let mut expected_debit_total = Decimal::from(0_i64);
    let mut expected_credit_total = Decimal::from(0_i64);
    for journal in expected {
        for line in &journal.lines {
            expected_debit_total = (&expected_debit_total + &line.debit).round(MONEY_SCALE);
            expected_credit_total = (&expected_credit_total + &line.credit).round(MONEY_SCALE);
            if journal.state != PlannedState::Voided {
                expected_by_account
                    .entry(line.account_id)
                    .or_insert_with(Amounts::zero)
                    .add(&line.debit, &line.credit);
                if let Some(tax_code_id) = line.tax_code_id {
                    expected_tax
                        .entry((tax_code_id, line.account_id))
                        .or_insert_with(Amounts::zero)
                        .add(&line.debit, &line.credit);
                }
            }
        }
    }
    let count_control = ControlSpec::compared(
        "journal_count",
        "batch",
        "batch".to_string(),
        "count",
        period,
        Some(batch.functional_currency.clone()),
        None,
        None,
        Some(expected.len() as i64),
        Some(actual.header_count),
        json!({
            "comparison": "exact migration journal-header count including voided and reversal lifecycle states",
            "corrective_remediation_basis": "validated remediated originals and reversal-only artifacts are excluded; additive replacement effects remain",
        }),
    );
    push_comparison_control(
        control_specs,
        exception_specs,
        count_control,
        "journal_count_mismatch",
        "migration journal count differs from independently recomputed source evidence".to_string(),
    );
    for (measure, expected_value, actual_value) in [
        ("debit_total", expected_debit_total, actual.debit_total.clone()),
        ("credit_total", expected_credit_total, actual.credit_total.clone()),
    ] {
        let control = ControlSpec::compared(
            "journal_count",
            "batch",
            "batch".to_string(),
            measure,
            period,
            Some(batch.functional_currency.clone()),
            Some(expected_value),
            Some(actual_value),
            None,
            None,
            json!({
                "comparison": "exact functional scale-8 journal movement total including voided and reversal lifecycle states",
                "corrective_remediation_basis": "validated remediated originals and reversal-only artifacts are excluded; additive replacement effects remain",
            }),
        );
        push_comparison_control(
            control_specs,
            exception_specs,
            control,
            "journal_sum_mismatch",
            format!(
                "migration journal exact functional {measure} differs from independently recomputed source evidence"
            ),
        );
    }

    for journal in expected {
        let expected_rate = journal.exchange_rate.clone().unwrap_or_else(|| Decimal::from(1_i64));
        let actual_journal_fx = actual_fx.get(&journal.group_key);
        if let Some(actual_journal_fx) = actual_journal_fx
            && actual_journal_fx.currency_code != journal.currency_code
        {
            exception_specs.push(ExceptionSpec::critical(
                "journal_currency_mismatch",
                format!(
                    "journal group {} committed currency {} differs from source evidence currency {}",
                    journal.group_key, actual_journal_fx.currency_code, journal.currency_code
                ),
                None,
                None,
                None,
            ));
        }
        let control = if let Some(actual_journal_fx) = actual_journal_fx {
            ControlSpec::compared(
                "journal_count",
                "journal_group",
                journal.group_key.clone(),
                "exchange_rate",
                period,
                Some(journal.currency_code.clone()),
                Some(expected_rate),
                Some(actual_journal_fx.exchange_rate.clone()),
                None,
                None,
                json!({
                    "journal_header_id": actual_journal_fx.journal_header_id,
                    "basis": "exact scale-8 transaction-to-functional exchange rate",
                }),
            )
        } else {
            ControlSpec::unresolved(
                "journal_count",
                "journal_group",
                journal.group_key.clone(),
                "exchange_rate",
                period,
                Some(journal.currency_code.clone()),
                Some(expected_rate),
                None,
                None,
                None,
                json!({"reason": "committed journal-header ownership lineage for this source group is missing or conflicted"}),
            )
        };
        push_comparison_control(
            control_specs,
            exception_specs,
            control,
            "journal_exchange_rate_mismatch",
            format!(
                "exchange rate for journal group {} differs from independently recomputed source evidence",
                journal.group_key
            ),
        );
    }

    let mut expected_movements = BTreeMap::<(Date, Uuid), Amounts>::new();
    let mut expected_foreign_movements = BTreeMap::<(Date, Uuid, String), Amounts>::new();
    for journal in expected {
        if journal.state == PlannedState::Voided {
            continue;
        }
        let (period_start, _) = month_period_containing(journal.entry_date);
        for line in &journal.lines {
            expected_movements
                .entry((period_start, line.account_id))
                .or_insert_with(Amounts::zero)
                .add(&line.debit, &line.credit);
            expected_foreign_movements
                .entry((period_start, line.account_id, journal.currency_code.clone()))
                .or_insert_with(Amounts::zero)
                .add(&line.foreign_debit, &line.foreign_credit);
        }
    }
    let mut actual_movements = BTreeMap::<(Date, Uuid), Amounts>::new();
    let mut actual_foreign_movements = BTreeMap::<(Date, Uuid, String), Amounts>::new();
    for line in &actual.lines {
        if line.status != "posted" {
            continue;
        }
        let (period_start, _) = month_period_containing(line.entry_date);
        actual_movements
            .entry((period_start, line.account_id))
            .or_insert_with(Amounts::zero)
            .add(&line.debit, &line.credit);
        actual_foreign_movements
            .entry((period_start, line.account_id, line.currency_code.clone()))
            .or_insert_with(Amounts::zero)
            .add(&line.foreign_debit, &line.foreign_credit);
    }

    let mut month_starts = expected_movements
        .keys()
        .map(|(period_start, _)| *period_start)
        .chain(actual_movements.keys().map(|(period_start, _)| *period_start))
        .collect::<BTreeSet<_>>();
    month_starts.extend(
        expected_foreign_movements
            .keys()
            .map(|(period_start, _, _)| *period_start)
            .chain(
                actual_foreign_movements
                    .keys()
                    .map(|(period_start, _, _)| *period_start),
            ),
    );
    if month_starts.is_empty() {
        let (cutoff_period_start, _) = month_period_containing(batch.cutoff_date);
        month_starts.insert(cutoff_period_start);
    }
    if let (Some(first_period), Some(last_period)) = (month_starts.first().copied(), month_starts.last().copied()) {
        let report_period_starts = match continuous_month_starts(first_period, last_period) {
            Some(periods) => periods,
            None => {
                exception_specs.push(ExceptionSpec::critical(
                    "report_period_partition_unresolved",
                    format!(
                        "calendar-period report controls span more than {MAX_CONTINUOUS_CONTROL_MONTHS} months and cannot be materialized truthfully"
                    ),
                    None,
                    None,
                    None,
                ));
                month_starts.iter().copied().collect()
            }
        };
        for period_start in report_period_starts {
            let month_period = month_period_containing(period_start);
            let control_period = (Some(month_period.0), Some(month_period.1));
            let expected_cumulative = cumulative_amounts_by_account(&expected_movements, period_start);
            let actual_cumulative = cumulative_amounts_by_account(&actual_movements, period_start);
            let account_ids = expected_cumulative
                .keys()
                .chain(actual_cumulative.keys())
                .copied()
                .collect::<BTreeSet<_>>();
            for account_id in account_ids {
                let expected_amounts = expected_cumulative
                    .get(&account_id)
                    .cloned()
                    .unwrap_or_else(Amounts::zero);
                let actual_amounts = actual_cumulative
                    .get(&account_id)
                    .cloned()
                    .unwrap_or_else(Amounts::zero);
                let account_number = accounts
                    .get(&account_id)
                    .map(|account| account.account_number.clone())
                    .unwrap_or_else(|| account_id.to_string());
                let control = ControlSpec::compared(
                    "trial_balance",
                    "account",
                    account_id.to_string(),
                    "net_debit",
                    control_period,
                    Some(batch.functional_currency.clone()),
                    Some(expected_amounts.net_debit()),
                    Some(actual_amounts.net_debit()),
                    None,
                    None,
                    json!({
                        "account_number": account_number,
                        "basis": "cumulative_trial_balance_as_of_calendar_month_end_exact_scale8",
                        "expected_debit": decimal_string(&expected_amounts.debit),
                        "expected_credit": decimal_string(&expected_amounts.credit),
                        "actual_debit": decimal_string(&actual_amounts.debit),
                        "actual_credit": decimal_string(&actual_amounts.credit),
                    }),
                );
                push_comparison_control(
                    control_specs,
                    exception_specs,
                    control,
                    "trial_balance_account_mismatch",
                    format!(
                        "trial balance for account {account_number} in calendar period {}..{} differs from independently recomputed source evidence",
                        month_period.0, month_period.1
                    ),
                );
            }

            let cumulative_foreign = |movements: &BTreeMap<(Date, Uuid, String), Amounts>| {
                let mut cumulative = BTreeMap::<(Uuid, String), Amounts>::new();
                for ((movement_period, account_id, currency_code), amounts) in movements {
                    if *movement_period <= period_start {
                        cumulative
                            .entry((*account_id, currency_code.clone()))
                            .or_insert_with(Amounts::zero)
                            .add(&amounts.debit, &amounts.credit);
                    }
                }
                cumulative
            };
            let expected_foreign_cumulative = cumulative_foreign(&expected_foreign_movements);
            let actual_foreign_cumulative = cumulative_foreign(&actual_foreign_movements);
            let foreign_keys = expected_foreign_cumulative
                .keys()
                .chain(actual_foreign_cumulative.keys())
                .cloned()
                .collect::<BTreeSet<_>>();
            for (account_id, currency_code) in foreign_keys {
                if currency_code == batch.functional_currency {
                    continue;
                }
                let expected_amounts = expected_foreign_cumulative
                    .get(&(account_id, currency_code.clone()))
                    .cloned()
                    .unwrap_or_else(Amounts::zero);
                let actual_amounts = actual_foreign_cumulative
                    .get(&(account_id, currency_code.clone()))
                    .cloned()
                    .unwrap_or_else(Amounts::zero);
                let account_number = accounts
                    .get(&account_id)
                    .map(|account| account.account_number.clone())
                    .unwrap_or_else(|| account_id.to_string());
                let subject_key = format!("{account_id}:{currency_code}");
                let control = ControlSpec::compared(
                    "trial_balance",
                    "account",
                    subject_key,
                    "net_debit",
                    control_period,
                    Some(currency_code.clone()),
                    Some(expected_amounts.net_debit()),
                    Some(actual_amounts.net_debit()),
                    None,
                    None,
                    json!({
                        "account_number": account_number,
                        "basis": "cumulative_transaction_currency_trial_balance_as_of_calendar_month_end_exact_scale8",
                        "expected_debit": decimal_string(&expected_amounts.debit),
                        "expected_credit": decimal_string(&expected_amounts.credit),
                        "actual_debit": decimal_string(&actual_amounts.debit),
                        "actual_credit": decimal_string(&actual_amounts.credit),
                    }),
                );
                push_comparison_control(
                    control_specs,
                    exception_specs,
                    control,
                    "trial_balance_account_currency_mismatch",
                    format!(
                        "trial balance for account {account_number} in currency {currency_code} and calendar period {}..{} differs from independently recomputed source evidence",
                        month_period.0, month_period.1
                    ),
                );
            }

            compare_statement_totals(
                &expected_cumulative,
                &actual_cumulative,
                &movement_amounts_by_account(&expected_movements, period_start),
                &movement_amounts_by_account(&actual_movements, period_start),
                &expected_cumulative,
                &actual_cumulative,
                accounts,
                batch,
                control_period,
                control_specs,
                exception_specs,
            );
        }
    }

    // Preserve tax expectations on the journal computation for the tax-control comparison by
    // encoding them in a batch-level comparison detail row. Detailed tax rows are compared separately
    // from the actual ledger in compare_tax_controls.
    let _ = expected_tax;
}

#[allow(clippy::too_many_arguments)]
fn compare_statement_totals(
    expected_balance_by_account: &BTreeMap<Uuid, Amounts>,
    actual_balance_by_account: &BTreeMap<Uuid, Amounts>,
    expected_pnl_by_account: &BTreeMap<Uuid, Amounts>,
    actual_pnl_by_account: &BTreeMap<Uuid, Amounts>,
    expected_cumulative_pnl_by_account: &BTreeMap<Uuid, Amounts>,
    actual_cumulative_pnl_by_account: &BTreeMap<Uuid, Amounts>,
    accounts: &BTreeMap<Uuid, AccountInfoRow>,
    batch: &BatchRow,
    period: (Option<Date>, Option<Date>),
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) {
    let account_ids = expected_balance_by_account
        .keys()
        .chain(actual_balance_by_account.keys())
        .chain(expected_pnl_by_account.keys())
        .chain(actual_pnl_by_account.keys())
        .chain(expected_cumulative_pnl_by_account.keys())
        .chain(actual_cumulative_pnl_by_account.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    let buckets = [
        "balance_sheet:assets",
        "balance_sheet:liabilities",
        "balance_sheet:equity_accounts",
        "balance_sheet:current_earnings",
        "profit_and_loss:revenue",
        "profit_and_loss:cost_of_revenue",
        "profit_and_loss:expenses",
        "profit_and_loss:other_income",
        "profit_and_loss:other_expenses",
    ];
    let mut expected_totals = buckets
        .iter()
        .map(|bucket| (bucket.to_string(), Decimal::from(0_i64)))
        .collect::<BTreeMap<_, _>>();
    let mut actual_totals = expected_totals.clone();
    let get = |values: &BTreeMap<Uuid, Amounts>, account_id: Uuid| {
        values.get(&account_id).cloned().unwrap_or_else(Amounts::zero)
    };
    for account_id in account_ids {
        let Some(account) = accounts.get(&account_id) else {
            continue;
        };
        let expected_balance = get(expected_balance_by_account, account_id);
        let actual_balance = get(actual_balance_by_account, account_id);
        let expected_pnl = get(expected_pnl_by_account, account_id);
        let actual_pnl = get(actual_pnl_by_account, account_id);
        let expected_cumulative_pnl = get(expected_cumulative_pnl_by_account, account_id);
        let actual_cumulative_pnl = get(actual_cumulative_pnl_by_account, account_id);
        let add = |totals: &mut BTreeMap<String, Decimal>, bucket: &str, amount: Decimal| {
            let entry = totals.get_mut(bucket).expect("statement bucket initialized");
            *entry = (entry.clone() + amount).round(MONEY_SCALE);
        };
        match account.account_type.as_str() {
            "asset" => {
                add(
                    &mut expected_totals,
                    "balance_sheet:assets",
                    expected_balance.net_debit(),
                );
                add(&mut actual_totals, "balance_sheet:assets", actual_balance.net_debit());
            }
            "liability" => {
                add(
                    &mut expected_totals,
                    "balance_sheet:liabilities",
                    expected_balance.normal_signed("credit"),
                );
                add(
                    &mut actual_totals,
                    "balance_sheet:liabilities",
                    actual_balance.normal_signed("credit"),
                );
            }
            "equity" => {
                add(
                    &mut expected_totals,
                    "balance_sheet:equity_accounts",
                    expected_balance.normal_signed("credit"),
                );
                add(
                    &mut actual_totals,
                    "balance_sheet:equity_accounts",
                    actual_balance.normal_signed("credit"),
                );
            }
            "revenue" | "cost_of_revenue" | "expense" | "other_income" | "other_expense" => {
                let bucket = match account.account_type.as_str() {
                    "revenue" => "profit_and_loss:revenue",
                    "cost_of_revenue" => "profit_and_loss:cost_of_revenue",
                    "expense" => "profit_and_loss:expenses",
                    "other_income" => "profit_and_loss:other_income",
                    _ => "profit_and_loss:other_expenses",
                };
                add(
                    &mut expected_totals,
                    bucket,
                    expected_pnl.normal_signed(&account.normal_balance),
                );
                add(
                    &mut actual_totals,
                    bucket,
                    actual_pnl.normal_signed(&account.normal_balance),
                );
                add(
                    &mut expected_totals,
                    "balance_sheet:current_earnings",
                    (expected_cumulative_pnl.credit - expected_cumulative_pnl.debit).round(MONEY_SCALE),
                );
                add(
                    &mut actual_totals,
                    "balance_sheet:current_earnings",
                    (actual_cumulative_pnl.credit - actual_cumulative_pnl.debit).round(MONEY_SCALE),
                );
            }
            _ => {}
        }
    }
    for (bucket, expected_value) in expected_totals {
        let actual_value = actual_totals
            .get(&bucket)
            .cloned()
            .unwrap_or_else(|| Decimal::from(0_i64));
        let report_kind = if bucket.starts_with("balance_sheet") {
            "balance_sheet"
        } else {
            "profit_and_loss"
        };
        let control = ControlSpec::compared(
            report_kind,
            "report_total",
            bucket.clone(),
            "value",
            period,
            Some(batch.functional_currency.clone()),
            Some(expected_value),
            Some(actual_value),
            None,
            None,
            json!({
                "statement_bucket": bucket,
                "basis": if report_kind == "balance_sheet" {
                    "cumulative_as_of_calendar_month_end_exact_scale8"
                } else {
                    "calendar_month_movement_exact_scale8"
                },
            }),
        );
        push_comparison_control(
            control_specs,
            exception_specs,
            control,
            "statement_total_mismatch",
            format!("statement control total {bucket} differs from independently recomputed source evidence"),
        );
    }
}

async fn compare_bank_controls(
    workspace_id: Uuid,
    expected_bank: &BTreeMap<Uuid, BankAmounts>,
    actual_bank: &BTreeMap<Uuid, BankAmounts>,
    period: (Option<Date>, Option<Date>),
    batch: &BatchRow,
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) -> laravel::Result<()> {
    let currency_rows: Vec<FinancialAccountRow> =
        db::query!("SELECT id, account_id, currency_code FROM financial_accounts WHERE workspace_id = {workspace_id}")
            .select_as()
            .await?;
    let currencies = currency_rows
        .into_iter()
        .map(|row| (row.id, row.currency_code))
        .collect::<BTreeMap<_, _>>();
    let financial_account_ids = expected_bank
        .keys()
        .chain(actual_bank.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    if financial_account_ids.is_empty() {
        control_specs.push(ControlSpec::not_applicable(
            "bank_transaction_count",
            "batch",
            "batch".to_string(),
            "count",
            period,
            Some(batch.functional_currency.clone()),
            json!({"reason": "no bank transaction source or committed staging evidence exists in this batch"}),
        ));
        return Ok(());
    }
    for financial_account_id in financial_account_ids {
        let currency_code = currencies
            .get(&financial_account_id)
            .cloned()
            .unwrap_or_else(|| batch.functional_currency.clone());
        let expected = expected_bank
            .get(&financial_account_id)
            .cloned()
            .unwrap_or_else(BankAmounts::zero);
        let actual = actual_bank
            .get(&financial_account_id)
            .cloned()
            .unwrap_or_else(BankAmounts::zero);
        let count_control = ControlSpec::compared(
            "bank_transaction_count",
            "financial_account",
            financial_account_id.to_string(),
            "count",
            period,
            Some(currency_code.clone()),
            None,
            None,
            Some(expected.count),
            Some(actual.count),
            json!({"financial_account_id": financial_account_id}),
        );
        push_comparison_control(
            control_specs,
            exception_specs,
            count_control,
            "bank_transaction_count_mismatch",
            format!(
                "bank transaction count for financial account {financial_account_id} differs from immutable source evidence"
            ),
        );
        for (measure, expected_value, actual_value) in [
            ("inflow_total", expected.inflow, actual.inflow),
            ("outflow_total", expected.outflow, actual.outflow),
        ] {
            let control = ControlSpec::compared(
                "bank_transaction_count",
                "financial_account",
                financial_account_id.to_string(),
                measure,
                period,
                Some(currency_code.clone()),
                Some(expected_value),
                Some(actual_value),
                None,
                None,
                json!({"financial_account_id": financial_account_id}),
            );
            push_comparison_control(
                control_specs,
                exception_specs,
                control,
                "bank_transaction_amount_mismatch",
                format!(
                    "bank transaction {measure} for financial account {financial_account_id} differs from immutable source evidence"
                ),
            );
        }
    }
    Ok(())
}

async fn compare_financial_account_balance_controls(
    workspace_id: Uuid,
    expected_journals: &[ExpectedJournal],
    actual: &ActualLedger,
    period: (Option<Date>, Option<Date>),
    batch: &BatchRow,
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) -> laravel::Result<()> {
    let financial_accounts: Vec<FinancialAccountRow> = db::query!(
        "SELECT id, account_id, currency_code FROM financial_accounts
         WHERE workspace_id = {workspace_id} ORDER BY id ASC"
    )
    .select_as()
    .await?;
    #[derive(db::FromRow)]
    struct OpeningActualRow {
        account_id: Uuid,
        debit: Decimal,
        credit: Decimal,
    }
    let opening_actual_rows: Vec<OpeningActualRow> = db::query!(
        "SELECT jl.account_id,
                COALESCE(SUM(jl.debit), 0) AS debit,
                COALESCE(SUM(jl.credit), 0) AS credit
         FROM migration_target_links links
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
         JOIN migration_objects objects
           ON objects.workspace_id = links.workspace_id
          AND objects.id = links.migration_object_id
         JOIN journal_lines jl
           ON jl.workspace_id = links.workspace_id
          AND jl.id = links.journal_line_id
         JOIN journal_headers jh
           ON jh.workspace_id = jl.workspace_id
          AND jh.id = jl.journal_header_id
         WHERE links.workspace_id = {workspace_id}
           AND identities.root_batch_id = {batch.root_batch_id}
           AND objects.source_object_type = 'opening_balance'
           AND links.link_kind = 'ownership'
           AND links.target_type = 'journal_line'
           AND links.assertion_state = 'linked'
           AND jh.status = 'posted'
         GROUP BY jl.account_id"
    )
    .select_as()
    .await?;
    let mut actual_opening_by_account = BTreeMap::<Uuid, Amounts>::new();
    for row in opening_actual_rows {
        actual_opening_by_account
            .entry(row.account_id)
            .or_insert_with(Amounts::zero)
            .add(&row.debit, &row.credit);
    }
    for financial in financial_accounts {
        let mut expected_closing = Amounts::zero();
        let mut expected_opening = Amounts::zero();
        for journal in expected_journals {
            if journal.state == PlannedState::Voided {
                continue;
            }
            for line in &journal.lines {
                if line.account_id == financial.account_id {
                    expected_closing.add(&line.debit, &line.credit);
                    if journal.opening_balance {
                        expected_opening.add(&line.debit, &line.credit);
                    }
                }
            }
        }
        let mut actual_closing = Amounts::zero();
        for line in &actual.lines {
            if line.status == "posted" && line.account_id == financial.account_id {
                actual_closing.add(&line.debit, &line.credit);
            }
        }
        let control = ControlSpec::compared(
            "cash_bank_balance",
            "financial_account",
            financial.id.to_string(),
            "closing_balance",
            period,
            Some(batch.functional_currency.clone()),
            Some(expected_closing.net_debit()),
            Some(actual_closing.net_debit()),
            None,
            None,
            json!({"ledger_account_id": financial.account_id, "basis": "functional_exact_scale8_net_debit"}),
        );
        push_comparison_control(
            control_specs,
            exception_specs,
            control,
            "cash_bank_closing_balance_mismatch",
            format!(
                "closing cash/bank balance for financial account {} differs from source evidence",
                financial.id
            ),
        );
        if batch.migration_mode != "full_history" {
            let opening_control = ControlSpec::compared(
                "cash_bank_balance",
                "financial_account",
                financial.id.to_string(),
                "opening_balance",
                period,
                Some(batch.functional_currency.clone()),
                Some(expected_opening.net_debit()),
                Some(
                    actual_opening_by_account
                        .get(&financial.account_id)
                        .cloned()
                        .unwrap_or_else(Amounts::zero)
                        .net_debit(),
                ),
                None,
                None,
                json!({
                    "ledger_account_id": financial.account_id,
                    "basis": "posted opening-balance lineage in functional currency",
                }),
            );
            push_comparison_control(
                control_specs,
                exception_specs,
                opening_control,
                "cash_bank_opening_balance_mismatch",
                format!(
                    "opening cash/bank balance for financial account {} differs from source evidence",
                    financial.id
                ),
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn compare_tax_controls(
    workspace_id: Uuid,
    expected_journals: &[ExpectedJournal],
    actual: &ActualLedger,
    accounts: &BTreeMap<Uuid, AccountInfoRow>,
    period: (Option<Date>, Option<Date>),
    batch: &BatchRow,
    control_specs: &mut Vec<ControlSpec>,
    exception_specs: &mut Vec<ExceptionSpec>,
) -> laravel::Result<()> {
    let mut expected_tax = BTreeMap::<(Uuid, Uuid), Amounts>::new();
    for journal in expected_journals {
        if journal.state == PlannedState::Voided {
            continue;
        }
        for line in &journal.lines {
            if let Some(tax_code_id) = line.tax_code_id {
                expected_tax
                    .entry((tax_code_id, line.account_id))
                    .or_insert_with(Amounts::zero)
                    .add(&line.debit, &line.credit);
            }
        }
    }
    let keys = expected_tax
        .keys()
        .chain(actual.tax_amounts.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    if keys.is_empty() {
        control_specs.push(ControlSpec::not_applicable(
            "tax_summary",
            "batch",
            "batch".to_string(),
            "tax_amount",
            period,
            Some(batch.functional_currency.clone()),
            json!({"reason": "no tax-code-tagged journal lines exist in source or committed evidence"}),
        ));
        return Ok(());
    }
    let tax_code_ids = keys
        .iter()
        .map(|(tax_code_id, _)| *tax_code_id)
        .collect::<BTreeSet<_>>();
    let mut tax_types = BTreeMap::<Uuid, String>::new();
    for tax_code_id in tax_code_ids {
        let tax_type: Option<String> =
            db::query!("SELECT tax_type FROM tax_codes WHERE workspace_id = {workspace_id} AND id = {tax_code_id}")
                .scalar()
                .await?;
        if let Some(tax_type) = tax_type {
            tax_types.insert(tax_code_id, tax_type);
        }
    }
    for (tax_code_id, account_id) in keys {
        let Some(account) = accounts.get(&account_id) else {
            continue;
        };
        let Some(tax_type) = tax_types.get(&tax_code_id) else {
            exception_specs.push(ExceptionSpec::critical(
                "tax_code_missing",
                format!("tax-code target {tax_code_id} is missing during verification"),
                None,
                None,
                None,
            ));
            continue;
        };
        // Match TaxExportService semantics: non-balance-sheet VAT tags carry taxable base rather
        // than tax amount, Input VAT and CWT are debit-normal, and other tax rows are credit-normal.
        if tax_type == "vat" && account.account_type != "asset" && account.account_type != "liability" {
            continue;
        }
        let expected_amounts = expected_tax
            .get(&(tax_code_id, account_id))
            .cloned()
            .unwrap_or_else(Amounts::zero);
        let actual_amounts = actual
            .tax_amounts
            .get(&(tax_code_id, account_id))
            .cloned()
            .unwrap_or_else(Amounts::zero);
        let debit_normal = (tax_type == "vat" && account.account_type == "asset") || tax_type == "cwt";
        let expected_value = if debit_normal {
            expected_amounts.net_debit()
        } else {
            expected_amounts.normal_signed("credit")
        };
        let actual_value = if debit_normal {
            actual_amounts.net_debit()
        } else {
            actual_amounts.normal_signed("credit")
        };
        let subject_key = format!("{tax_code_id}:{account_id}");
        let control = ControlSpec::compared(
            "tax_summary",
            "tax_code",
            subject_key.clone(),
            "tax_amount",
            period,
            Some(batch.functional_currency.clone()),
            Some(expected_value),
            Some(actual_value),
            None,
            None,
            json!({
                "tax_code_id": tax_code_id,
                "account_id": account_id,
                "tax_type": tax_type,
                "account_type": account.account_type,
                "basis": "TaxExportService net_tax_amount semantics",
            }),
        );
        push_comparison_control(
            control_specs,
            exception_specs,
            control,
            "tax_summary_mismatch",
            format!("tax-code total {subject_key} differs from independently recomputed source evidence"),
        );
    }
    Ok(())
}
