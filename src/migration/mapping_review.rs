use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::accounting::money::normalize_currency;
use crate::migration::dependency_input_sha256;
use crate::migration::file_import::{MAX_SNAPSHOT_OBJECTS, parse_migration_date};

const MAPPING_REVIEW_VERSION: &str = "mapping-review-v2";
const MAX_COLLISION_CANDIDATES: usize = 20;
const MAX_ACCOUNTANT_NOTE_BYTES: usize = 8192;
const MAX_COLLISION_TARGET_ROWS: usize = 50_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MappingProposalGenerationResult {
    pub batch_id: Uuid,
    pub root_batch_id: Uuid,
    pub created_count: i64,
    pub unchanged_count: i64,
    pub refreshed_count: i64,
    pub mapping_count: i64,
    pub idempotent_replay: bool,
    pub review_version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MappingSignoffInput {
    pub workspace_id: Uuid,
    pub actor_user_id: i64,
    pub mapping_id: Uuid,
    pub expected_mapping_version: i32,
    pub expected_dependency_input_sha256: String,
    pub decision_type: String,
    pub decision_target_type: Option<String>,
    pub decision_target_id: Option<Uuid>,
    pub resolution_reason: Option<String>,
    pub accountant_note: Option<String>,
    pub decision_evidence_json: Option<Value>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MappingSignoffResult {
    pub mapping_id: Uuid,
    pub decision_id: Uuid,
    pub state_id: Uuid,
    pub subject_type: String,
    pub subject_key: String,
    pub status: String,
    pub mapping_version: i32,
    pub decision_sha256: String,
    pub dependency_input_sha256: String,
    pub idempotent_replay: bool,
}

pub struct MigrationMappingReviewService;

impl MigrationMappingReviewService {
    /// Must run inside `with_workspace_context`: generation is one tenant transaction,
    /// and its advisory lock is transaction-scoped.
    pub async fn generate_proposals(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<MappingProposalGenerationResult> {
        revalidate_mapping_actor(workspace_id, actor_user_id, None).await?;
        let batch = load_batch(workspace_id, batch_id).await?;
        let lock_key = format!("migration-mapping-proposals:{workspace_id}:{}", batch.root_batch_id);
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;
        let batch = lock_batch(workspace_id, batch_id).await?;
        if batch.status != "mapping_review" {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "mapping proposals can be generated only while the batch is in mapping_review",
            ));
        }

        let objects = load_current_root_objects(workspace_id, batch.root_batch_id).await?;
        let targets = load_collision_targets(workspace_id).await?;
        let functional_currency = load_functional_currency(workspace_id).await?;
        let subjects =
            extract_mapping_subjects(&objects, &functional_currency, batch.cutoff_date, &batch.migration_mode);
        let mut created = 0_i64;
        let mut unchanged = 0_i64;
        let mut refreshed = 0_i64;

        for subject in subjects.values() {
            let proposal = propose_mapping(subject, &targets, &functional_currency);
            match load_mapping_state(
                workspace_id,
                batch.root_batch_id,
                &subject.subject_type,
                &subject.subject_key,
            )
            .await?
            {
                None => {
                    insert_mapping_version(MappingVersionInsert {
                        workspace_id,
                        root_batch_id: batch.root_batch_id,
                        introduced_batch_id: batch_id,
                        subject,
                        proposal: &proposal,
                        mapping_version: 1,
                        supersedes_mapping_id: None,
                        actor_user_id,
                        existing_state_id: None,
                        state_status_override: None,
                    })
                    .await?;
                    created += 1;
                }
                Some(state) => {
                    let dependency_unchanged = state.current_dependency_input_sha256 == subject.dependency_input_sha256;
                    let evidence_schema_stale =
                        state.current_proposal_version.as_deref() != Some(MAPPING_REVIEW_VERSION);
                    if dependency_unchanged && !evidence_schema_stale {
                        unchanged += 1;
                        continue;
                    }
                    let next_version = state.current_mapping_version + 1;
                    let mut refreshed_proposal = proposal.clone();
                    let mut state_status_override = None;
                    if dependency_unchanged {
                        // Evidence-only refresh never carries or creates signoff intent on the new row;
                        // the terminal state belongs to the immutable approval/rejection chain.
                        if matches!(state.status.as_str(), "approved" | "rejected") {
                            state_status_override = Some(state.status.clone());
                        }
                    } else if state.status == "approved" {
                        refreshed_proposal.status = "stale_requires_reapproval".to_string();
                        refreshed_proposal.resolution_reason = Some(
                            "source mapping dependency input changed materially; explicit reapproval is required"
                                .to_string(),
                        );
                    }
                    insert_mapping_version(MappingVersionInsert {
                        workspace_id,
                        root_batch_id: batch.root_batch_id,
                        introduced_batch_id: batch_id,
                        subject,
                        proposal: &refreshed_proposal,
                        mapping_version: next_version,
                        supersedes_mapping_id: Some(state.current_mapping_id),
                        actor_user_id,
                        existing_state_id: Some(state.id),
                        state_status_override,
                    })
                    .await?;
                    refreshed += 1;
                }
            }
        }

        let mapping_count: i64 = db::query!(
            "SELECT COUNT(*) FROM migration_mapping_states
             WHERE workspace_id = {workspace_id} AND root_batch_id = {batch.root_batch_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        let changed = created + refreshed;
        Ok(MappingProposalGenerationResult {
            batch_id,
            root_batch_id: batch.root_batch_id,
            created_count: created,
            unchanged_count: unchanged,
            refreshed_count: refreshed,
            mapping_count,
            idempotent_replay: changed == 0,
            review_version: MAPPING_REVIEW_VERSION.to_string(),
        })
    }

    /// Must run inside `with_workspace_context`: signoff is one tenant transaction,
    /// and its advisory lock is transaction-scoped.
    pub async fn signoff(input: MappingSignoffInput) -> laravel::Result<MappingSignoffResult> {
        validate_signoff_input(&input)?;
        let base_mapping = load_mapping(input.workspace_id, input.mapping_id).await?;
        if dependency_input_sha256(&base_mapping.dependency_input_json) != base_mapping.dependency_input_sha256 {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "immutable mapping dependency-input hash does not match its canonical dependency evidence",
            ));
        }
        let subject_type = base_mapping.subject_type.clone();
        let actor_capability =
            revalidate_mapping_actor(input.workspace_id, input.actor_user_id, Some(&subject_type)).await?;
        let root_lock_key = format!(
            "migration-mapping-proposals:{}:{}",
            input.workspace_id, base_mapping.root_batch_id
        );
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({root_lock_key}, 0))")
            .statement()
            .await?;
        let lock_key = format!(
            "migration-mapping-signoff:{}:{}:{}:{}",
            input.workspace_id, base_mapping.root_batch_id, base_mapping.subject_type, base_mapping.subject_key
        );
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;

        let note_hash = input
            .accountant_note
            .as_deref()
            .map(|note| hex::encode(Sha256::digest(note.as_bytes())));
        let request_hash = signoff_request_sha256(&input, &base_mapping, note_hash.as_deref(), &actor_capability);
        if let Some(replay) =
            find_signoff_replay(input.workspace_id, &base_mapping, &input.idempotency_key, &request_hash).await?
        {
            return match replay {
                SignoffReplay::Exact(result) => Ok(result),
                SignoffReplay::Conflict => Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "migration_mapping_signoff_idempotency_conflict: idempotency key was already used with different signoff input",
                )),
            };
        }

        let state = load_mapping_state(
            input.workspace_id,
            base_mapping.root_batch_id,
            &base_mapping.subject_type,
            &base_mapping.subject_key,
        )
        .await?
        .ok_or_else(|| laravel::abort_with(StatusCode::CONFLICT, "migration mapping state missing"))?;
        if state.current_mapping_id != input.mapping_id {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "migration mapping has been superseded; sign off the current mapping version",
            ));
        }
        if base_mapping.mapping_version != input.expected_mapping_version
            || base_mapping.dependency_input_sha256 != input.expected_dependency_input_sha256
            || state.current_dependency_input_sha256 != input.expected_dependency_input_sha256
        {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "mapping version or dependency-input hash does not match the immutable mapping evidence",
            ));
        }
        let corrective_evidence = input
            .decision_evidence_json
            .as_ref()
            .and_then(|evidence| evidence.get("corrective_remediation"))
            .and_then(Value::as_object);
        let mut corrective_redecision = false;
        if state.status == "approved"
            && let Some(evidence) = corrective_evidence
        {
            let report_id = evidence
                .get("remediates_verification_report_id")
                .and_then(Value::as_str)
                .and_then(|value| value.parse::<Uuid>().ok());
            let parent_batch_id = evidence
                .get("parent_batch_id")
                .and_then(Value::as_str)
                .and_then(|value| value.parse::<Uuid>().ok());
            if let (Some(report_id), Some(parent_batch_id)) = (report_id, parent_batch_id) {
                corrective_redecision = db::query!(
                    "SELECT EXISTS (
                         SELECT 1
                         FROM migration_verification_reports reports
                         JOIN migration_batches batches
                           ON batches.workspace_id = reports.workspace_id
                          AND batches.id = reports.batch_id
                         WHERE reports.workspace_id = {input.workspace_id}
                           AND reports.id = {report_id}
                           AND batches.id = {parent_batch_id}
                           AND batches.root_batch_id = {base_mapping.root_batch_id}
                           AND batches.batch_kind IN ('initial_migration', 'corrective_remediation')
                           AND batches.status IN ('remediation_required', 'remediating')
                           AND reports.batch_id = {parent_batch_id}
                           AND reports.verification_type = 'post_commit_verification'
                           AND reports.overall_result IN ('failed', 'unresolved')
                     )"
                )
                .scalar()
                .await?
                .unwrap_or(false);
            }
        }
        if !corrective_redecision
            && !matches!(
                state.status.as_str(),
                "proposed" | "needs_review" | "stale_requires_reapproval"
            )
        {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "mapping is already approved, rejected, or superseded",
            ));
        }
        let validated_reuse_target = validate_signoff_decision(&input, &base_mapping).await?;

        let next_version = base_mapping.mapping_version + 1;
        let status = if matches!(input.decision_type.as_str(), "create_new" | "reuse_existing") {
            "approved"
        } else {
            "rejected"
        };
        let target_diff = build_target_diff(&input, &base_mapping, validated_reuse_target)?;
        let decision_action = match input.decision_type.as_str() {
            "create_new" | "reuse_existing" | "quarantine" => Some(input.decision_type.as_str()),
            _ => None,
        };
        let new_mapping_id = str::uuid();
        let correlation_id = str::uuid();
        let mut evidence_metadata = base_mapping.evidence_metadata.clone();
        evidence_metadata["signoff_idempotency_key"] = json!(input.idempotency_key);
        evidence_metadata["signoff_request_sha256"] = json!(request_hash);
        evidence_metadata["signoff_review_version"] = json!(MAPPING_REVIEW_VERSION);
        let proposed_target_type = if input.decision_type == "reuse_existing" {
            input.decision_target_type.as_deref()
        } else if input.decision_type == "create_new" {
            base_mapping.proposed_target_type.as_deref()
        } else {
            None
        };
        let proposed_target_id = if input.decision_type == "reuse_existing" {
            input.decision_target_id
        } else {
            None
        };
        let resolution_reason = input.resolution_reason.clone();
        let dependency_input = base_mapping.dependency_input_json.clone();
        let dependency_hash = base_mapping.dependency_input_sha256.clone();
        let source_display_metadata = base_mapping.source_display_metadata.clone();
        let subject_object_identity_id = base_mapping.subject_object_identity_id;
        let introduced_batch_id = base_mapping.introduced_batch_id;
        let root_batch_id = base_mapping.root_batch_id;
        let subject_key = base_mapping.subject_key.clone();
        let actor_user_id = input.actor_user_id;
        db::query!(
            "INSERT INTO migration_mappings (
                 id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
                 subject_object_identity_id, source_display_metadata, dependency_input_json, dependency_input_sha256,
                 proposed_target_type, proposed_target_id, decision_action, status, confidence_basis_points,
                 evidence_metadata, resolution_reason, mapping_version, supersedes_mapping_id,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {new_mapping_id}, {input.workspace_id}, {root_batch_id}, {introduced_batch_id}, {subject_type}, {subject_key},
                 {subject_object_identity_id}, {source_display_metadata}, {dependency_input}, {dependency_hash},
                 {proposed_target_type}, {proposed_target_id}, {decision_action}, {status}, {base_mapping.confidence_basis_points},
                 {evidence_metadata}, {resolution_reason}, {next_version}, {input.mapping_id},
                 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;

        let decision_id = str::uuid();
        let signed_off_at = laravel::now();
        let decision_hash_input = json!({
            "actor_capability": actor_capability,
            "accountant_note_sha256": note_hash,
            "decision_target_id": input.decision_target_id,
            "decision_target_type": input.decision_target_type,
            "decision_type": input.decision_type,
            "dependency_input_sha256": dependency_hash,
            "mapping_id": new_mapping_id,
            "mapping_version": next_version,
            "signed_off_at": signed_off_at.to_string(),
            "signed_off_by": input.actor_user_id,
            "target_diff_json": target_diff,
        });
        let decision_sha256 = dependency_input_sha256(&decision_hash_input);
        let decision_type = input.decision_type.as_str();
        let decision_target_type = input.decision_target_type.as_deref();
        let decision_target_id = input.decision_target_id;
        let signed_off_by = input.actor_user_id;
        let accountant_note_sha256 = note_hash.as_deref();
        db::query!(
            "INSERT INTO migration_mapping_decisions (
                 id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
                 decision_type, decision_target_type, decision_target_id, target_diff_json,
                 actor_capability, signed_off_by, signed_off_at, accountant_note_sha256, correlation_id
             ) VALUES (
                 {decision_id}, {input.workspace_id}, {new_mapping_id}, {next_version}, {decision_sha256}, {dependency_hash},
                 {decision_type}, {decision_target_type}, {decision_target_id}, {target_diff},
                 {actor_capability}, {signed_off_by}, {signed_off_at}, {accountant_note_sha256}, {correlation_id}
             )"
        )
        .insert()
        .await?;

        let updated_state_id: Option<Uuid> = db::query!(
            "UPDATE migration_mapping_states
             SET current_mapping_id = {new_mapping_id}, status = {status},
                 current_dependency_input_sha256 = {dependency_hash}, version = version + 1,
                 actor_type = 'user', actor_user_id = {actor_user_id}, correlation_id = {correlation_id}, updated_at = now()
             WHERE workspace_id = {input.workspace_id} AND id = {state.id} AND current_mapping_id = {input.mapping_id}
             RETURNING id"
        )
        .scalar()
        .await?;
        let state_id = updated_state_id.ok_or_else(|| {
            laravel::abort_with(
                StatusCode::CONFLICT,
                "migration mapping state changed concurrently; signoff was not applied",
            )
        })?;

        Ok(MappingSignoffResult {
            mapping_id: new_mapping_id,
            decision_id,
            state_id,
            subject_type: base_mapping.subject_type,
            subject_key: base_mapping.subject_key,
            status: status.to_string(),
            mapping_version: next_version,
            decision_sha256,
            dependency_input_sha256: dependency_hash,
            idempotent_replay: false,
        })
    }

    pub async fn list_mappings(workspace_id: Uuid, batch_id: Uuid, limit: i64, offset: i64) -> laravel::Result<Value> {
        let batch = load_batch(workspace_id, batch_id).await?;
        let rows: Vec<MappingListRow> = db::query!(
            "SELECT state.id AS state_id,
                    current.id AS mapping_id,
                    state.root_batch_id,
                    current.introduced_batch_id,
                    state.subject_type,
                    state.subject_key,
                    current.subject_object_identity_id,
                    current.source_display_metadata,
                    current.dependency_input_json,
                    current.dependency_input_sha256,
                    current.proposed_target_type,
                    current.proposed_target_id,
                    current.decision_action,
                    state.status,
                    current.mapping_version,
                    current.confidence_basis_points,
                    current.evidence_metadata,
                    current.resolution_reason
             FROM migration_mapping_states state
             JOIN migration_mappings current
               ON current.workspace_id = state.workspace_id
              AND current.id = state.current_mapping_id
             WHERE state.workspace_id = {workspace_id}
               AND state.root_batch_id = {batch.root_batch_id}
             ORDER BY state.subject_type ASC, state.subject_key ASC
             LIMIT {limit} OFFSET {offset}"
        )
        .select_as()
        .await?;

        let mut mappings = Vec::new();
        for row in rows {
            let root_batch_id = row.root_batch_id;
            let subject_type = row.subject_type.as_str();
            let subject_key = row.subject_key.as_str();
            let decision_rows: Vec<MappingDecisionRow> = db::query!(
                "SELECT decision.id AS decision_id,
                        decision.decision_sha256,
                        decision.decision_type,
                        decision.decision_target_type,
                        decision.decision_target_id,
                        decision.target_diff_json,
                        decision.actor_capability,
                        decision.signed_off_by,
                        decision.signed_off_at,
                        decision.accountant_note_sha256
                 FROM migration_mappings decision_mapping
                 JOIN migration_mapping_decisions decision
                   ON decision.workspace_id = decision_mapping.workspace_id
                  AND decision.mapping_id = decision_mapping.id
                 WHERE decision_mapping.workspace_id = {workspace_id}
                   AND decision_mapping.root_batch_id = {root_batch_id}
                   AND decision_mapping.subject_type = {subject_type}
                   AND decision_mapping.subject_key = {subject_key}
                 ORDER BY decision_mapping.mapping_version ASC, decision.signed_off_at ASC, decision.id ASC"
            )
            .select_as()
            .await?;
            let decisions = decision_rows
                .into_iter()
                .map(|decision| {
                    json!({
                        "id": decision.decision_id,
                        "decision_sha256": decision.decision_sha256,
                        "decision_type": decision.decision_type,
                        "decision_target_type": decision.decision_target_type,
                        "decision_target_id": decision.decision_target_id,
                        "target_diff_json": decision.target_diff_json,
                        "actor_capability": decision.actor_capability,
                        "signed_off_by": decision.signed_off_by,
                        "signed_off_at": decision.signed_off_at.to_string(),
                        "accountant_note_sha256": decision.accountant_note_sha256,
                    })
                })
                .collect::<Vec<_>>();
            mappings.push(json!({
                "state_id": row.state_id,
                "mapping_id": row.mapping_id,
                "root_batch_id": row.root_batch_id,
                "introduced_batch_id": row.introduced_batch_id,
                "subject_type": row.subject_type,
                "subject_key": row.subject_key,
                "subject_object_identity_id": row.subject_object_identity_id,
                "source_display_metadata": row.source_display_metadata,
                "dependency_input_json": row.dependency_input_json,
                "dependency_input_sha256": row.dependency_input_sha256,
                "proposed_target_type": row.proposed_target_type,
                "proposed_target_id": row.proposed_target_id,
                "decision_action": row.decision_action,
                "status": row.status,
                "mapping_version": row.mapping_version,
                "confidence_basis_points": row.confidence_basis_points,
                "evidence_metadata": row.evidence_metadata,
                "resolution_reason": row.resolution_reason,
                "decisions": decisions,
            }));
        }
        let total_count: i64 = db::query!(
            "SELECT COUNT(*) FROM migration_mapping_states
             WHERE workspace_id = {workspace_id} AND root_batch_id = {batch.root_batch_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        Ok(json!({
            "batch_id": batch_id,
            "root_batch_id": batch.root_batch_id,
            "mappings": mappings,
            "pagination": {
                "limit": limit,
                "offset": offset,
                "total_count": total_count,
            },
            "review_version": MAPPING_REVIEW_VERSION,
        }))
    }
}

#[derive(db::FromRow)]
struct BatchRow {
    root_batch_id: Uuid,
    status: String,
    cutoff_date: Date,
    migration_mode: String,
}

async fn load_batch(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT root_batch_id, status, cutoff_date, migration_mode FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

async fn lock_batch(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT root_batch_id, status, cutoff_date, migration_mode FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}
         FOR NO KEY UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

async fn revalidate_mapping_actor(
    workspace_id: Uuid,
    actor_user_id: i64,
    subject_type: Option<&str>,
) -> laravel::Result<String> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    let Some(role) = role else {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only workspace members may review migration mappings",
        ));
    };
    if !matches!(role.as_str(), "owner" | "admin" | "accountant") {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only owner, admin, or accountant workspace members may review migration mappings",
        ));
    }
    if matches!(subject_type, Some("tax_code" | "currency" | "opening_balance_policy"))
        && !matches!(role.as_str(), "owner" | "accountant")
    {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "tax, currency, and opening-balance policy migration mappings require owner or accountant signoff",
        ));
    }
    Ok(role)
}

#[derive(db::FromRow)]
struct CurrentObjectRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    source_object_type: String,
    canonical_payload_json: Value,
    presence_state: String,
    parse_status: String,
    normalization_status: String,
}

async fn load_current_root_objects(workspace_id: Uuid, root_batch_id: Uuid) -> laravel::Result<Vec<CurrentObjectRow>> {
    let limit = MAX_SNAPSHOT_OBJECTS as i64 + 1;
    let rows: Vec<CurrentObjectRow> = db::query!(
        "SELECT identities.id AS object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.canonical_payload_json,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status
         FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         JOIN migration_object_identities identities
           ON identities.workspace_id = states.workspace_id
          AND identities.id = states.object_identity_id
         WHERE states.workspace_id = {workspace_id}
           AND identities.root_batch_id = {root_batch_id}
           AND states.disposition IN ('pending', 'mapped', 'approved', 'committed', 'reused_existing')
         ORDER BY identities.id ASC, objects.id ASC
         LIMIT {limit}"
    )
    .select_as()
    .await?;
    if rows.len() > MAX_SNAPSHOT_OBJECTS {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "migration object inventory exceeds the bounded mapping-review object cap",
        ));
    }
    Ok(rows)
}

async fn load_functional_currency(workspace_id: Uuid) -> laravel::Result<String> {
    db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id}")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace missing"))
}

#[derive(Clone)]
struct MappingSubject {
    subject_type: String,
    subject_key: String,
    subject_object_identity_id: Option<Uuid>,
    source_display_metadata: Value,
    dependency_input_json: Value,
    dependency_input_sha256: String,
    duplicate_subject_keys: Vec<String>,
}

pub(crate) fn canonical_mapping_text(value: &str) -> String {
    value
        .to_lowercase()
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) async fn active_party_duplicate_exists(
    workspace_id: Uuid,
    party_type: &str,
    name: &str,
    tax_id: Option<&str>,
) -> laravel::Result<bool> {
    let name = canonical_mapping_text(name);
    let tax_id = tax_id.map(canonical_mapping_text);
    let rows: Vec<PartyDuplicateRow> = db::query!(
        "SELECT name, tax_id FROM parties
         WHERE workspace_id = {workspace_id} AND party_type = {party_type} AND is_active = TRUE"
    )
    .select_as()
    .await?;
    Ok(rows.into_iter().any(|row| {
        canonical_mapping_text(&row.name) == name
            || tax_id.as_deref().is_some_and(|source| {
                !source.is_empty() && row.tax_id.as_deref().map(canonical_mapping_text).as_deref() == Some(source)
            })
    }))
}

#[derive(db::FromRow)]
struct PartyDuplicateRow {
    name: String,
    tax_id: Option<String>,
}

fn canonical_optional(value: Option<String>) -> Value {
    value
        .map(|value| canonical_mapping_text(&value))
        .filter(|value| !value.is_empty())
        .map(Value::String)
        .unwrap_or(Value::Null)
}

fn text_field(payload: &Value, aliases: &[&str]) -> Option<String> {
    for alias in aliases {
        for container in ["normalized", "fields"] {
            if let Some(value) = payload[container]
                .as_object()
                .and_then(|object| object.get(*alias))
                .and_then(Value::as_str)
            {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

fn canonical_decimal_text(value: &str) -> String {
    let value = canonical_mapping_text(value);
    if !value.bytes().any(|byte| matches!(byte, b'e' | b'E'))
        && let Ok(decimal) = Decimal::from_str(&value)
    {
        return decimal.normalized().to_string();
    }
    if !value.contains(".") {
        return if value == "-0" { "0".to_string() } else { value };
    }
    let mut value = value.trim_end_matches('0').trim_end_matches('.').to_string();
    if value == "-0" || value.is_empty() {
        value = "0".to_string();
    }
    value
}

fn canonical_date_text(value: &str) -> String {
    parse_migration_date(value)
        .map(|date| date.to_string())
        .unwrap_or_else(|_| canonical_mapping_text(value))
}

fn dependency_value(value: Option<String>) -> Value {
    canonical_optional(value)
}

fn dependency_decimal_value(value: Option<String>) -> Value {
    canonical_optional(value.map(|value| canonical_decimal_text(&value)))
}

fn dependency_date_value(value: Option<String>) -> Value {
    canonical_optional(value.map(|value| canonical_date_text(&value)))
}

fn display_field(payload: &Value, aliases: &[&str]) -> Value {
    text_field(payload, aliases).map(Value::String).unwrap_or(Value::Null)
}

fn display_transformed_field(payload: &Value, aliases: &[&str], transform: fn(&str) -> String) -> Value {
    text_field(payload, aliases)
        .map(|value| Value::String(transform(&value)))
        .unwrap_or(Value::Null)
}

fn display_canonical_field(payload: &Value, aliases: &[&str]) -> Value {
    display_transformed_field(payload, aliases, canonical_mapping_text)
}

fn display_decimal_field(payload: &Value, aliases: &[&str]) -> Value {
    display_transformed_field(payload, aliases, canonical_decimal_text)
}

fn display_date_field(payload: &Value, aliases: &[&str]) -> Value {
    display_transformed_field(payload, aliases, canonical_date_text)
}

fn canonical_currency_text(value: &str) -> String {
    normalize_currency(value).unwrap_or_else(|_| canonical_mapping_text(value))
}

fn display_currency_field(payload: &Value, aliases: &[&str]) -> Value {
    display_transformed_field(payload, aliases, canonical_currency_text)
}

fn canonical_financial_account_kind_text(value: &str) -> String {
    let normalized = canonical_mapping_text(value).replace(['-', ' '], "_");
    match normalized.as_str() {
        "e_wallet" | "e_wallet_account" | "ewallet" => "ewallet".to_string(),
        "creditcard" | "credit_card_account" => "credit_card".to_string(),
        "cash_on_hand" | "petty_cash" => "cash".to_string(),
        "checking" | "savings" | "money_market" => "bank".to_string(),
        _ => normalized,
    }
}

pub(crate) fn inferred_financial_account_kind(payload: &Value) -> Option<String> {
    if let Some(explicit) = text_field(payload, &["financial_account_kind", "account_kind"]) {
        return Some(canonical_financial_account_kind_text(&explicit));
    }
    let subtype = text_field(payload, &["subtype", "account_subtype", "detail_type"])
        .map(|value| canonical_financial_account_kind_text(&value));
    if subtype
        .as_deref()
        .is_some_and(|kind| matches!(kind, "bank" | "cash" | "credit_card" | "ewallet"))
    {
        return subtype;
    }
    let account_type =
        text_field(payload, &["account_type", "type"]).map(|value| canonical_financial_account_kind_text(&value));
    if account_type
        .as_deref()
        .is_some_and(|kind| matches!(kind, "bank" | "cash" | "credit_card" | "ewallet"))
    {
        return account_type;
    }
    None
}

pub(crate) fn mapping_dependency_input(
    subject_type: &str,
    object_type: &str,
    payload: &Value,
    presence_state: &str,
) -> Option<Value> {
    let mut dependency = match subject_type {
        "account" if object_type == "account" => json!({
            "account_number": dependency_value(text_field(payload, &["account_number", "account_no", "number", "num", "acctnum"])),
            "currency": dependency_value(text_field(payload, &["currency", "currency_code"])),
            "name": dependency_value(text_field(payload, &["name", "account", "account_name"])),
            "subtype": dependency_value(text_field(payload, &["subtype", "account_subtype", "detail_type"])),
            "type": dependency_value(text_field(payload, &["account_type", "type"])),
        }),
        "party" if matches!(object_type, "customer" | "vendor" | "employee") => json!({
            "contact_identity": {
                "email": dependency_value(text_field(payload, &["email", "contact_email", "billing_email"])),
                "phone": dependency_value(text_field(payload, &["phone", "contact_phone", "primary_phone"])),
            },
            "name": dependency_value(text_field(payload, &[
                "legal_name", "display_name", "name", "customer", "vendor", "employee",
            ])),
            "party_type": object_type,
            "tax_id": dependency_value(text_field(payload, &["tax_id", "tin", "tax_id_number", "tax_registration_number"])),
        }),
        "tax_code" if object_type == "tax_code" => {
            let bir_classification = dependency_value(text_field(payload, &["bir_classification"]));
            let explicit_atc_code = dependency_value(text_field(payload, &["atc_code", "atc"]));
            let atc_code = if explicit_atc_code.is_null() {
                bir_classification.clone()
            } else {
                explicit_atc_code
            };
            json!({
                "atc_code": atc_code,
                "bir_classification": bir_classification,
                "code": dependency_value(text_field(payload, &["code", "tax_code", "tax_code_id"])),
                "effective_from": dependency_date_value(text_field(payload, &["effective_from", "effective_date"])),
                "effective_to": dependency_date_value(text_field(payload, &["effective_to", "end_date"])),
                "name": dependency_value(text_field(payload, &["name", "tax_name"])),
                "rate": dependency_decimal_value(text_field(payload, &["rate", "tax_rate"])),
                "type": dependency_value(text_field(payload, &["tax_type", "type"])),
                "vat_classification": dependency_value(text_field(payload, &["vat_classification"])),
            })
        }
        "dimension" if matches!(object_type, "class" | "location") => json!({
            "code": dependency_value(text_field(payload, &["code", "dimension_code"])),
            "dimension_type": object_type,
            "name": dependency_value(text_field(payload, &["name", "class", "location"])),
        }),
        "financial_account" if object_type == "account" => {
            inferred_financial_account_kind(payload)?;
            json!({
                "account_kind": dependency_value(inferred_financial_account_kind(payload)),
                "currency": dependency_value(text_field(payload, &["currency", "currency_code"])),
                "institution_name": dependency_value(text_field(payload, &["institution_name", "institution", "bank_name", "bank"])),
                "account_mask": dependency_value(text_field(payload, &["account_mask", "mask", "account_number_last4", "last4"])),
                "ledger_account_key": dependency_value(text_field(payload, &[
                    "ledger_account_key", "ledger_account_number", "account_number", "account_no", "number", "num", "acctnum",
                ])),
                "name": dependency_value(text_field(payload, &["name", "account", "account_name"])),
            })
        }
        _ => return None,
    };
    dependency["presence_state"] = json!(presence_state);
    Some(dependency)
}

fn extract_mapping_subjects(
    objects: &[CurrentObjectRow],
    functional_currency: &str,
    cutoff_date: Date,
    migration_mode: &str,
) -> BTreeMap<(String, String), MappingSubject> {
    let mut subjects = BTreeMap::<(String, String), MappingSubject>::new();
    let mut currency_evidence: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    currency_evidence
        .entry(functional_currency.trim().to_ascii_uppercase())
        .or_default();

    for object in objects {
        let payload = &object.canonical_payload_json;
        let object_type = object.source_object_type.as_str();
        for currency in currency_fields(payload) {
            currency_evidence.entry(currency).or_default().push(json!({
                "member_name": payload["source"]["member_name"].clone(),
                "migration_object_id": object.migration_object_id,
                "object_identity_id": object.object_identity_id,
                "object_type": object_type,
                "row_number": payload["source"]["row_number"].clone(),
                "section_name": payload["source"]["section_name"].clone(),
                "sheet_name": payload["source"]["sheet_name"].clone(),
            }));
        }
        let mut subject_types = match object_type {
            "account" => vec!["account"],
            "customer" | "vendor" | "employee" => vec!["party"],
            "tax_code" => vec!["tax_code"],
            "class" | "location" => vec!["dimension"],
            _ => Vec::new(),
        };
        if object_type == "account" && inferred_financial_account_kind(payload).is_some() {
            subject_types.push("financial_account");
        }
        for subject_type in subject_types {
            let Some(dependency) = mapping_dependency_input(subject_type, object_type, payload, &object.presence_state)
            else {
                continue;
            };
            let display = json!({
                "migration_object_id": object.migration_object_id,
                "object_identity_id": object.object_identity_id,
                "object_type": object_type,
                "presence_state": object.presence_state,
                "proposed_target_attributes": display_attributes(subject_type, object_type, payload, cutoff_date),
                "source": payload["source"].clone(),
            });
            let identity_key = object.object_identity_id.to_string();
            subjects.insert(
                (subject_type.to_string(), identity_key.clone()),
                MappingSubject {
                    subject_type: subject_type.to_string(),
                    subject_key: identity_key,
                    subject_object_identity_id: Some(object.object_identity_id),
                    dependency_input_sha256: dependency_input_sha256(&dependency),
                    dependency_input_json: dependency,
                    source_display_metadata: display,
                    duplicate_subject_keys: Vec::new(),
                },
            );
        }
    }

    if migration_mode != "full_history" {
        let opening_balance_row_count = objects
            .iter()
            .filter(|object| {
                object.source_object_type == "opening_balance"
                    && object.presence_state == "present"
                    && object.parse_status == "parsed"
                    && object.normalization_status == "normalized"
            })
            .count() as i64;
        let dependency = json!({
            "cutoff_date": cutoff_date.to_string(),
            "migration_mode": migration_mode,
            "opening_balance_row_count": opening_balance_row_count,
        });
        let subject_key = format!("opening_balance_policy:{migration_mode}:{cutoff_date}");
        subjects.insert(
            ("opening_balance_policy".to_string(), subject_key.clone()),
            MappingSubject {
                subject_type: "opening_balance_policy".to_string(),
                subject_key,
                subject_object_identity_id: None,
                dependency_input_sha256: dependency_input_sha256(&dependency),
                dependency_input_json: dependency.clone(),
                source_display_metadata: json!({
                    "object_type": "opening_balance_policy",
                    "proposed_target_attributes": dependency,
                }),
                duplicate_subject_keys: Vec::new(),
            },
        );
    }

    for (currency, references) in currency_evidence {
        let currency = currency.to_ascii_uppercase();
        let dependency = json!({"currency_code": currency});
        let subject_key = format!("currency:{currency}");
        let source_reference_count = references.len();
        let source_references = references
            .into_iter()
            .take(MAX_COLLISION_CANDIDATES)
            .collect::<Vec<_>>();
        subjects.insert(
            ("currency".to_string(), subject_key.clone()),
            MappingSubject {
                subject_type: "currency".to_string(),
                subject_key,
                subject_object_identity_id: None,
                dependency_input_sha256: dependency_input_sha256(&dependency),
                dependency_input_json: dependency,
                source_display_metadata: json!({
                    "object_type": "currency",
                    "proposed_target_attributes": {"currency_code": currency},
                    "source_reference_count": source_reference_count,
                    "source_references": source_references,
                }),
                duplicate_subject_keys: Vec::new(),
            },
        );
    }
    let mut dependency_groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for subject in subjects.values() {
        if subject.subject_object_identity_id.is_some() {
            dependency_groups
                .entry((subject.subject_type.clone(), subject.dependency_input_sha256.clone()))
                .or_default()
                .push(subject.subject_key.clone());
        }
    }
    let duplicate_groups = dependency_groups
        .into_iter()
        .filter_map(|((subject_type, hash), keys)| (keys.len() > 1).then_some(((subject_type, hash), keys)))
        .collect::<BTreeMap<_, _>>();
    for subject in subjects.values_mut() {
        if let Some(keys) =
            duplicate_groups.get(&(subject.subject_type.clone(), subject.dependency_input_sha256.clone()))
        {
            subject.duplicate_subject_keys = keys.clone();
        }
    }
    subjects
}

pub(crate) fn currency_fields(payload: &Value) -> Vec<String> {
    let mut currencies = BTreeSet::new();
    for container in ["normalized", "fields"] {
        if let Some(object) = payload[container].as_object() {
            for key in ["currency", "currency_code"] {
                if let Some(value) = object.get(key).and_then(Value::as_str) {
                    let value = value.trim().to_ascii_uppercase();
                    if value.len() == 3 && value.bytes().all(|byte| byte.is_ascii_uppercase()) {
                        currencies.insert(value);
                    }
                }
            }
        }
    }
    currencies.into_iter().collect()
}

// Explicit ATC aliases are the target classification when present; otherwise the
// QuickBooks BIR classification is the same target-copied BIR/ATC semantic.
fn tax_atc_code_field(payload: &Value) -> Option<String> {
    text_field(payload, &["atc_code", "atc"]).or_else(|| text_field(payload, &["bir_classification"]))
}

fn display_attributes(subject_type: &str, object_type: &str, payload: &Value, cutoff_date: Date) -> Value {
    match subject_type {
        "account" => json!({
            "account_number": display_field(payload, &["account_number", "account_no", "number", "num", "acctnum"]),
            "account_type": display_canonical_field(payload, &["account_type", "type"]),
            "currency_code": display_currency_field(payload, &["currency", "currency_code"]),
            "name": display_field(payload, &["name", "account", "account_name"]),
            "subtype": display_field(payload, &["subtype", "account_subtype", "detail_type"]),
        }),
        "party" => json!({
            "email": display_field(payload, &["email", "contact_email", "billing_email"]),
            "name": display_field(payload, &["legal_name", "display_name", "name", "customer", "vendor", "employee"]),
            "party_type": object_type,
            "phone": display_field(payload, &["phone", "contact_phone", "primary_phone"]),
            "tax_id": display_field(payload, &["tax_id", "tin", "tax_id_number", "tax_registration_number"]),
        }),
        "tax_code" => {
            let explicit_effective_from = display_date_field(payload, &["effective_from", "effective_date"]);
            let effective_from = if explicit_effective_from.is_null() {
                json!(cutoff_date.to_string())
            } else {
                explicit_effective_from
            };
            json!({
                "atc_code": tax_atc_code_field(payload).map(Value::String).unwrap_or(Value::Null),
                "code": display_field(payload, &["code", "tax_code", "tax_code_id"]),
                "effective_from": effective_from,
                "effective_to": display_date_field(payload, &["effective_to", "end_date"]),
                "name": display_field(payload, &["name", "tax_name"]),
                "rate": display_decimal_field(payload, &["rate", "tax_rate"]),
                "tax_type": display_canonical_field(payload, &["tax_type", "type"]),
                "vat_classification": display_canonical_field(payload, &["vat_classification"]),
            })
        }
        "dimension" => json!({
            "code": display_field(payload, &["code", "dimension_code"]),
            "dimension_type": object_type,
            "name": display_field(payload, &["name", "class", "location"]),
        }),
        "financial_account" => json!({
            "account_kind": inferred_financial_account_kind(payload).map(Value::String).unwrap_or(Value::Null),
            "account_mask": display_field(payload, &["account_mask", "mask", "account_number_last4", "last4"]),
            "currency_code": display_currency_field(payload, &["currency", "currency_code"]),
            "institution_name": display_field(payload, &["institution_name", "institution", "bank_name", "bank"]),
            "ledger_account_key": display_field(payload, &[
                "ledger_account_key", "ledger_account_number", "account_number", "account_no", "number", "num", "acctnum",
            ]),
            "name": display_field(payload, &["name", "account", "account_name"]),
        }),
        _ => json!({}),
    }
}

#[derive(Clone)]
struct MappingProposal {
    proposed_target_type: Option<String>,
    proposed_target_id: Option<Uuid>,
    decision_action: String,
    status: String,
    confidence_basis_points: Option<i32>,
    evidence_metadata: Value,
    resolution_reason: Option<String>,
}

fn propose_mapping(subject: &MappingSubject, targets: &CollisionTargets, functional_currency: &str) -> MappingProposal {
    if subject.subject_type == "opening_balance_policy" {
        return MappingProposal {
            proposed_target_type: Some("policy".to_string()),
            proposed_target_id: None,
            decision_action: "create_new".to_string(),
            status: "proposed".to_string(),
            confidence_basis_points: Some(9000),
            evidence_metadata: json!({
                "collision_candidates": [],
                "opening_balance_policy": {
                    "requires_explicit_opening_balance_evidence": true,
                },
                "proposal_version": MAPPING_REVIEW_VERSION,
            }),
            resolution_reason: None,
        }
        .with_create_attributes(&subject.source_display_metadata["proposed_target_attributes"]);
    }

    if subject.subject_type == "currency" {
        let code = subject.dependency_input_json["currency_code"]
            .as_str()
            .unwrap_or_default();
        let functional = functional_currency.trim().to_ascii_uppercase();
        let foreign = code != functional;
        let invalid_target_attributes = invalid_target_copied_attributes("currency", &json!({"currency_code": code}));
        let invalid_currency = !invalid_target_attributes.is_empty();
        return MappingProposal {
            proposed_target_type: Some("policy".to_string()),
            proposed_target_id: None,
            decision_action: "create_new".to_string(),
            status: if foreign || invalid_currency {
                "needs_review"
            } else {
                "proposed"
            }
            .to_string(),
            confidence_basis_points: Some(if foreign { 2500 } else { 8000 }),
            evidence_metadata: json!({
                "collision_candidates": [],
                "currency_policy": {
                    "functional_currency": functional_currency,
                    "requires_explicit_rate_and_rounding_evidence": foreign,
                    "source_currency": code,
                },
                "invalid_target_attributes": invalid_target_attributes,
                "proposal_version": MAPPING_REVIEW_VERSION,
            }),
            resolution_reason: if invalid_currency {
                Some(format!(
                    "target-copied attribute(s) are invalid for the Books target schema: {}",
                    invalid_target_attributes.join(",")
                ))
            } else {
                foreign.then(|| {
                    "foreign currency requires explicit owner/accountant treatment for rates, source/home amounts, and rounding".to_string()
                })
            },
        };
    }

    let source_present = subject.dependency_input_json["presence_state"].as_str() == Some("present");
    if !source_present {
        let create_attributes = &subject.source_display_metadata["proposed_target_attributes"];
        return MappingProposal {
            proposed_target_type: Some("no_target".to_string()),
            proposed_target_id: None,
            decision_action: "quarantine".to_string(),
            status: "needs_review".to_string(),
            confidence_basis_points: Some(0),
            evidence_metadata: json!({
                "collision_candidates": [],
                "missing_required_fields": missing_required_fields(subject),
                "presence_state": subject.dependency_input_json["presence_state"],
                "proposal_version": MAPPING_REVIEW_VERSION,
            }),
            resolution_reason: Some(
                "source object is removed, deleted, or absent in the current extract; explicit quarantine/remediation review is required"
                    .to_string(),
            ),
        }
        .with_create_attributes(create_attributes);
    }

    let (collisions, collision_candidates_truncated) = collision_candidates(subject, targets);
    let exact = collisions
        .iter()
        .filter(|candidate| candidate.exact && candidate.active)
        .collect::<Vec<_>>();
    let create_attributes = &subject.source_display_metadata["proposed_target_attributes"];
    let missing_required = missing_required_fields(subject);
    let invalid_target_attributes = invalid_target_copied_attributes(
        &subject.subject_type,
        &subject.source_display_metadata["proposed_target_attributes"],
    );
    let classification_conflict = tax_classification_conflict(subject);
    let (decision_action, target_type, target_id, confidence) = if exact.len() == 1 {
        (
            "reuse_existing",
            Some(subject.subject_type.clone()),
            Some(exact[0].id),
            if exact[0].strong_key { 9200 } else { 7200 },
        )
    } else {
        ("create_new", Some(subject.subject_type.clone()), None, 7000)
    };
    let has_duplicate_sources = !subject.duplicate_subject_keys.is_empty();
    let needs_review = !missing_required.is_empty()
        || !invalid_target_attributes.is_empty()
        || classification_conflict
        || !collisions.is_empty() && exact.len() != 1
        || exact.len() > 1
        || has_duplicate_sources
        || collision_candidates_truncated;
    MappingProposal {
        proposed_target_type: target_type,
        proposed_target_id: target_id,
        decision_action: decision_action.to_string(),
        status: if needs_review { "needs_review" } else { "proposed" }.to_string(),
        confidence_basis_points: Some(confidence),
        evidence_metadata: json!({
            "collision_candidates_truncated": collision_candidates_truncated,
            "collision_candidates": collisions.iter().take(MAX_COLLISION_CANDIDATES).map(|candidate| {
                json!({
                    "active": candidate.active,
                    "exact": candidate.exact,
                    "exact_unique_key_conflict": candidate.exact_unique_key_conflict,
                    "id": candidate.id,
                    "matched_fields": candidate.matched_fields,
                    "strong_key": candidate.strong_key,
                    "summary": candidate.summary,
                })
            }).collect::<Vec<_>>(),
            "duplicate_source_subject_keys": subject.duplicate_subject_keys.iter().take(MAX_COLLISION_CANDIDATES).collect::<Vec<_>>(),
            "duplicate_source_subject_count": subject.duplicate_subject_keys.len(),
            "invalid_target_attributes": invalid_target_attributes,
            "missing_required_fields": missing_required,
            "tax_classification_conflict": classification_conflict,
            "proposal_version": MAPPING_REVIEW_VERSION,
        }),
        resolution_reason: if needs_review {
            Some(if has_duplicate_sources {
                "multiple source objects share identical mapping dependency evidence; explicit duplicate/reuse review is required"
                    .to_string()
            } else if classification_conflict {
                "source BIR classification and explicit ATC code disagree; explicit classification review is required".to_string()
            } else if !invalid_target_attributes.is_empty() {
                format!(
                    "target-copied attribute(s) are invalid for the Books target schema: {}",
                    invalid_target_attributes.join(",")
                )
            } else if !collisions.is_empty() {
                "existing Books reference-data collision requires explicit reuse/create review".to_string()
            } else if !missing_required.is_empty() {
                format!(
                    "source mapping dependency is missing required field(s): {}",
                    missing_required.join(",")
                )
            } else {
                "mapping requires explicit review".to_string()
            })
        } else {
            None
        },
    }
    .with_create_attributes(create_attributes)
}

impl MappingProposal {
    fn with_create_attributes(mut self, create_attributes: &Value) -> Self {
        self.evidence_metadata["create_attributes"] = create_attributes.clone();
        self
    }
}

fn missing_required_fields(subject: &MappingSubject) -> Vec<&'static str> {
    missing_required_dependency_fields(&subject.subject_type, &subject.dependency_input_json)
}

fn missing_creation_required_fields(subject_type: &str, dependency: &Value) -> Vec<&'static str> {
    let mut missing = Vec::new();
    let mut require = |key: &'static str| {
        if dependency[key].is_null() {
            missing.push(key);
        }
    };
    match subject_type {
        "account" => {
            require("account_number");
            require("currency");
            require("name");
            require("type");
        }
        "party" => require("name"),
        "tax_code" => {
            require("code");
            require("rate");
            require("type");
        }
        "dimension" => {
            require("code");
            require("name");
        }
        "financial_account" => {
            require("account_kind");
            require("currency");
            require("ledger_account_key");
            require("name");
        }
        _ => {}
    }
    missing.sort_unstable();
    missing.dedup();
    missing
}

fn tax_classification_conflict(subject: &MappingSubject) -> bool {
    if subject.subject_type != "tax_code" {
        return false;
    }
    let bir = &subject.dependency_input_json["bir_classification"];
    let atc = &subject.dependency_input_json["atc_code"];
    !bir.is_null() && !atc.is_null() && bir != atc
}

fn invalid_target_copied_attributes(subject_type: &str, attrs: &Value) -> Vec<&'static str> {
    let mut invalid = Vec::new();
    match subject_type {
        "account" => {
            if !required_target_text_valid(attrs, "account_number", Some(20)) {
                invalid.push("account_number");
            }
            if !required_target_text_valid(attrs, "name", None) {
                invalid.push("name");
            }
            if !target_enum_valid(
                attrs,
                "account_type",
                &[
                    "asset",
                    "liability",
                    "equity",
                    "revenue",
                    "expense",
                    "cost_of_revenue",
                    "other_income",
                    "other_expense",
                ],
            ) {
                invalid.push("account_type");
            }
            if !target_currency_valid(attrs, "currency_code") {
                invalid.push("currency_code");
            }
            if !optional_target_text_valid(attrs, "subtype", None) {
                invalid.push("subtype");
            }
        }
        "party" => {
            if !required_target_text_valid(attrs, "name", None) {
                invalid.push("name");
            }
            if !target_enum_valid(attrs, "party_type", &["customer", "vendor", "employee", "other"]) {
                invalid.push("party_type");
            }
            for key in ["email", "phone", "tax_id"] {
                if !optional_target_text_valid(attrs, key, None) {
                    invalid.push(key);
                }
            }
        }
        "tax_code" => {
            if !required_target_text_valid(attrs, "code", Some(32)) {
                invalid.push("code");
            }
            if !required_target_text_valid(attrs, "name", None) {
                invalid.push("name");
            }
            if !target_enum_valid(attrs, "tax_type", &["vat", "ewt", "percentage", "income", "other"]) {
                invalid.push("tax_type");
            }
            if !optional_target_text_valid(attrs, "atc_code", Some(20)) {
                invalid.push("atc_code");
            }
            if attrs["rate"].is_null() || !valid_tax_rate_text(attrs["rate"].as_str().unwrap_or_default()) {
                invalid.push("rate");
            }
            if !optional_target_enum_valid(
                attrs,
                "vat_classification",
                &["vatable", "vat_exempt", "zero_rated", "non_vat"],
            ) {
                invalid.push("vat_classification");
            }
            for key in ["effective_from", "effective_to"] {
                if !optional_target_date_valid(attrs, key) {
                    invalid.push(key);
                }
            }
        }
        "dimension" => {
            if !target_enum_valid(attrs, "dimension_type", &["department", "location", "class", "project"]) {
                invalid.push("dimension_type");
            }
            if !required_target_text_valid(attrs, "code", Some(32)) {
                invalid.push("code");
            }
            if !required_target_text_valid(attrs, "name", None) {
                invalid.push("name");
            }
        }
        "financial_account" => {
            if !required_target_text_valid(attrs, "name", None) {
                invalid.push("name");
            }
            if !target_enum_valid(
                attrs,
                "account_kind",
                &["bank", "cash", "credit_card", "ewallet", "other"],
            ) {
                invalid.push("account_kind");
            }
            if !target_currency_valid(attrs, "currency_code") {
                invalid.push("currency_code");
            }
            if !optional_target_text_valid(attrs, "institution_name", None) {
                invalid.push("institution_name");
            }
            if !optional_target_text_valid(attrs, "account_mask", Some(16)) {
                invalid.push("account_mask");
            }
            if !required_target_text_valid(attrs, "ledger_account_key", Some(20)) {
                invalid.push("ledger_account_key");
            }
        }
        "currency" if !target_currency_valid(attrs, "currency_code") => {
            invalid.push("currency_code");
        }
        "currency" => {}
        _ => {}
    }
    invalid.sort_unstable();
    invalid.dedup();
    invalid
}

fn target_attr_text<'a>(attrs: &'a Value, key: &str) -> Option<&'a str> {
    attrs[key].as_str().filter(|value| !value.is_empty())
}

fn target_text_valid(value: &str, max_chars: Option<usize>) -> bool {
    !value.contains('\0') && max_chars.is_none_or(|max| value.chars().count() <= max)
}

fn required_target_text_valid(attrs: &Value, key: &str, max_chars: Option<usize>) -> bool {
    target_attr_text(attrs, key).is_some_and(|value| target_text_valid(value, max_chars))
}

fn optional_target_text_valid(attrs: &Value, key: &str, max_chars: Option<usize>) -> bool {
    attrs[key].is_null() || target_attr_text(attrs, key).is_some_and(|value| target_text_valid(value, max_chars))
}

fn target_enum_valid(attrs: &Value, key: &str, allowed: &[&str]) -> bool {
    target_attr_text(attrs, key).is_some_and(|value| allowed.contains(&value))
}

fn optional_target_enum_valid(attrs: &Value, key: &str, allowed: &[&str]) -> bool {
    attrs[key].is_null() || target_enum_valid(attrs, key, allowed)
}

fn target_currency_valid(attrs: &Value, key: &str) -> bool {
    target_attr_text(attrs, key)
        .is_some_and(|value| normalize_currency(value).is_ok_and(|normalized| normalized == value))
}

fn optional_target_date_valid(attrs: &Value, key: &str) -> bool {
    attrs[key].is_null() || target_attr_text(attrs, key).is_some_and(|value| parse_migration_date(value).is_ok())
}

fn valid_tax_rate_text(value: &str) -> bool {
    if value.is_empty()
        || value.bytes().any(|byte| matches!(byte, b',' | b'e' | b'E'))
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut parts = unsigned.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some()
        || integer.bytes().filter(|byte| byte.is_ascii_digit()).count() + fraction.unwrap_or_default().len() == 0
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.unwrap_or_default().bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    if fraction.is_some_and(|fraction| fraction.len() > 6) {
        return false;
    }
    let Ok(decimal) = Decimal::from_str(value) else {
        return false;
    };
    decimal >= Decimal::from(0) && decimal < Decimal::from(10_000)
}

fn missing_required_dependency_fields(subject_type: &str, dependency: &Value) -> Vec<&'static str> {
    let mut missing = Vec::new();
    let mut require = |key: &'static str| {
        if dependency[key].is_null() {
            missing.push(key);
        }
    };
    match subject_type {
        "account" => {
            require("account_number");
            require("currency");
            require("name");
            require("type");
        }
        "party" => require("name"),
        "tax_code" => {
            require("code");
            require("rate");
            require("type");
            if dependency["atc_code"].is_null() && dependency["vat_classification"].is_null() {
                missing.push("bir_classification");
            }
        }
        "dimension" => {
            require("code");
            require("name");
        }
        "financial_account" => {
            require("account_kind");
            require("currency");
            require("ledger_account_key");
            require("name");
        }
        _ => {}
    }
    missing.sort_unstable();
    missing.dedup();
    missing
}

fn bounded_summary_text(value: &str) -> String {
    const MAX_SUMMARY_BYTES: usize = 256;
    if value.len() <= MAX_SUMMARY_BYTES {
        return value.to_string();
    }
    let mut end = 0;
    for (index, ch) in value.char_indices() {
        let next = index + ch.len_utf8();
        if next > MAX_SUMMARY_BYTES {
            break;
        }
        end = next;
    }
    format!("{}…", &value[..end])
}

#[derive(Clone)]
struct CollisionCandidate {
    id: Uuid,
    exact: bool,
    exact_unique_key_conflict: bool,
    strong_key: bool,
    active: bool,
    matched_fields: Vec<&'static str>,
    summary: String,
}

fn push_collision_index(index: &mut BTreeMap<String, Vec<usize>>, key: String, row_index: usize) {
    if !key.is_empty() {
        index.entry(key).or_default().push(row_index);
    }
}

fn collision_row_indices(first: Option<&Vec<usize>>, second: Option<&Vec<usize>>) -> (Vec<usize>, bool) {
    let mut indices = BTreeSet::new();
    if let Some(values) = first {
        indices.extend(values.iter().copied());
    }
    if let Some(values) = second {
        indices.extend(values.iter().copied());
    }
    let truncated = indices.len() > MAX_COLLISION_CANDIDATES;
    (indices.into_iter().take(MAX_COLLISION_CANDIDATES).collect(), truncated)
}

struct CollisionTargets {
    accounts: Vec<AccountTargetRow>,
    account_number_index: BTreeMap<String, Vec<usize>>,
    account_name_index: BTreeMap<String, Vec<usize>>,
    parties: Vec<PartyTargetRow>,
    party_name_index: BTreeMap<String, Vec<usize>>,
    party_tax_id_index: BTreeMap<String, Vec<usize>>,
    tax_codes: Vec<TaxCodeTargetRow>,
    tax_code_index: BTreeMap<String, Vec<usize>>,
    tax_name_index: BTreeMap<String, Vec<usize>>,
    dimensions: Vec<DimensionTargetRow>,
    dimension_code_index: BTreeMap<String, Vec<usize>>,
    dimension_name_index: BTreeMap<String, Vec<usize>>,
    financial_accounts: Vec<FinancialAccountTargetRow>,
    financial_mask_index: BTreeMap<String, Vec<usize>>,
    financial_ledger_index: BTreeMap<String, Vec<usize>>,
    financial_name_index: BTreeMap<String, Vec<usize>>,
}

async fn load_collision_targets(workspace_id: Uuid) -> laravel::Result<CollisionTargets> {
    let target_limit = MAX_COLLISION_TARGET_ROWS as i64 + 1;
    let accounts: Vec<AccountTargetRow> = db::query!(
        "SELECT id, account_number, name, account_type, subtype, currency_code, is_active
         FROM accounts WHERE workspace_id = {workspace_id}
         ORDER BY account_number ASC, id ASC
         LIMIT {target_limit}"
    )
    .select_as()
    .await?;
    let parties: Vec<PartyTargetRow> = db::query!(
        "SELECT id, name, party_type, tax_id, email, phone, is_active
         FROM parties WHERE workspace_id = {workspace_id}
         ORDER BY name ASC, id ASC
         LIMIT {target_limit}"
    )
    .select_as()
    .await?;
    let tax_codes: Vec<TaxCodeTargetRow> = db::query!(
        "SELECT id, code, name, tax_type, atc_code, rate::text AS rate, vat_classification,
                effective_from, effective_to, is_active
         FROM tax_codes WHERE workspace_id = {workspace_id}
         ORDER BY code ASC, id ASC
         LIMIT {target_limit}"
    )
    .select_as()
    .await?;
    let dimensions: Vec<DimensionTargetRow> = db::query!(
        "SELECT id, dimension_type, code, name, is_active
         FROM dimensions WHERE workspace_id = {workspace_id}
         ORDER BY dimension_type ASC, code ASC, id ASC
         LIMIT {target_limit}"
    )
    .select_as()
    .await?;
    let financial_accounts: Vec<FinancialAccountTargetRow> = db::query!(
        "SELECT financial.id, financial.account_id, financial.name, financial.institution_name,
                financial.account_mask, financial.account_kind, financial.currency_code, financial.is_active,
                ledger.account_number AS ledger_account_key,
                ledger.is_active AS ledger_account_is_active
         FROM financial_accounts financial
         JOIN accounts ledger
           ON ledger.workspace_id = financial.workspace_id
          AND ledger.id = financial.account_id
         WHERE financial.workspace_id = {workspace_id}
         ORDER BY financial.name ASC, financial.id ASC
         LIMIT {target_limit}"
    )
    .select_as()
    .await?;
    if accounts.len() > MAX_COLLISION_TARGET_ROWS
        || parties.len() > MAX_COLLISION_TARGET_ROWS
        || tax_codes.len() > MAX_COLLISION_TARGET_ROWS
        || dimensions.len() > MAX_COLLISION_TARGET_ROWS
        || financial_accounts.len() > MAX_COLLISION_TARGET_ROWS
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace reference-data inventory exceeds the bounded collision-scan cap",
        ));
    }
    let mut account_number_index = BTreeMap::<String, Vec<usize>>::new();
    let mut account_name_index = BTreeMap::<String, Vec<usize>>::new();
    for (index, target) in accounts.iter().enumerate() {
        push_collision_index(
            &mut account_number_index,
            canonical_mapping_text(&target.account_number),
            index,
        );
        push_collision_index(&mut account_name_index, canonical_mapping_text(&target.name), index);
    }
    let mut party_name_index = BTreeMap::<String, Vec<usize>>::new();
    let mut party_tax_id_index = BTreeMap::<String, Vec<usize>>::new();
    for (index, target) in parties.iter().enumerate() {
        push_collision_index(
            &mut party_name_index,
            format!(
                "{}\u{0}{}",
                canonical_mapping_text(&target.party_type),
                canonical_mapping_text(&target.name)
            ),
            index,
        );
        if let Some(tax_id) = target.tax_id.as_deref() {
            push_collision_index(
                &mut party_tax_id_index,
                format!(
                    "{}\u{0}{}",
                    canonical_mapping_text(&target.party_type),
                    canonical_mapping_text(tax_id)
                ),
                index,
            );
        }
    }
    let mut tax_code_index = BTreeMap::<String, Vec<usize>>::new();
    let mut tax_name_index = BTreeMap::<String, Vec<usize>>::new();
    for (index, target) in tax_codes.iter().enumerate() {
        push_collision_index(&mut tax_code_index, canonical_mapping_text(&target.code), index);
        push_collision_index(&mut tax_name_index, canonical_mapping_text(&target.name), index);
    }
    let mut dimension_code_index = BTreeMap::<String, Vec<usize>>::new();
    let mut dimension_name_index = BTreeMap::<String, Vec<usize>>::new();
    for (index, target) in dimensions.iter().enumerate() {
        push_collision_index(
            &mut dimension_code_index,
            format!(
                "{}\u{0}{}",
                canonical_mapping_text(&target.dimension_type),
                canonical_mapping_text(&target.code)
            ),
            index,
        );
        push_collision_index(
            &mut dimension_name_index,
            format!(
                "{}\u{0}{}",
                canonical_mapping_text(&target.dimension_type),
                canonical_mapping_text(&target.name)
            ),
            index,
        );
    }
    let mut financial_mask_index = BTreeMap::<String, Vec<usize>>::new();
    let mut financial_ledger_index = BTreeMap::<String, Vec<usize>>::new();
    let mut financial_name_index = BTreeMap::<String, Vec<usize>>::new();
    for (index, target) in financial_accounts.iter().enumerate() {
        if let Some(mask) = target.account_mask.as_deref() {
            push_collision_index(&mut financial_mask_index, canonical_mapping_text(mask), index);
        }
        push_collision_index(
            &mut financial_ledger_index,
            canonical_mapping_text(&target.ledger_account_key),
            index,
        );
        push_collision_index(
            &mut financial_name_index,
            format!(
                "{}\u{0}{}",
                canonical_mapping_text(target.institution_name.as_deref().unwrap_or_default()),
                canonical_mapping_text(&target.name)
            ),
            index,
        );
    }
    Ok(CollisionTargets {
        accounts,
        account_number_index,
        account_name_index,
        parties,
        party_name_index,
        party_tax_id_index,
        tax_codes,
        tax_code_index,
        tax_name_index,
        dimensions,
        dimension_code_index,
        dimension_name_index,
        financial_accounts,
        financial_mask_index,
        financial_ledger_index,
        financial_name_index,
    })
}

#[derive(db::FromRow)]
struct AccountTargetRow {
    id: Uuid,
    account_number: String,
    name: String,
    account_type: String,
    subtype: Option<String>,
    currency_code: String,
    is_active: bool,
}

#[derive(db::FromRow)]
struct PartyTargetRow {
    id: Uuid,
    name: String,
    party_type: String,
    tax_id: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    is_active: bool,
}

#[derive(db::FromRow)]
struct TaxCodeTargetRow {
    id: Uuid,
    code: String,
    name: String,
    tax_type: String,
    atc_code: Option<String>,
    rate: String,
    vat_classification: Option<String>,
    effective_from: Date,
    effective_to: Option<Date>,
    is_active: bool,
}

#[derive(db::FromRow)]
struct DimensionTargetRow {
    id: Uuid,
    dimension_type: String,
    code: String,
    name: String,
    is_active: bool,
}

#[derive(db::FromRow)]
struct FinancialAccountTargetRow {
    id: Uuid,
    account_id: Uuid,
    name: String,
    institution_name: Option<String>,
    account_mask: Option<String>,
    account_kind: String,
    currency_code: String,
    is_active: bool,
    ledger_account_key: String,
    ledger_account_is_active: bool,
}

fn collision_candidates(subject: &MappingSubject, targets: &CollisionTargets) -> (Vec<CollisionCandidate>, bool) {
    let dependency = &subject.dependency_input_json;
    let mut candidates = Vec::new();
    let mut truncated = false;
    match subject.subject_type.as_str() {
        "account" => {
            let source_number = dependency["account_number"].as_str().unwrap_or_default();
            let source_name = dependency["name"].as_str().unwrap_or_default();
            let (indices, was_truncated) = collision_row_indices(
                (!source_number.is_empty())
                    .then(|| targets.account_number_index.get(source_number))
                    .flatten(),
                (!source_name.is_empty())
                    .then(|| targets.account_name_index.get(source_name))
                    .flatten(),
            );
            truncated |= was_truncated;
            for index in indices {
                let target = &targets.accounts[index];
                let target_number = canonical_mapping_text(&target.account_number);
                let target_name = canonical_mapping_text(&target.name);
                let mut matched = Vec::new();
                if !source_number.is_empty() && source_number == target_number {
                    matched.push("account_number");
                }
                if !source_name.is_empty() && source_name == target_name {
                    matched.push("name");
                }
                let exact = !source_number.is_empty()
                    && source_number == target_number
                    && source_name == target_name
                    && dependency["type"].as_str().unwrap_or_default() == canonical_mapping_text(&target.account_type)
                    && dependency["subtype"].as_str().unwrap_or_default()
                        == canonical_mapping_text(target.subtype.as_deref().unwrap_or_default())
                    && (dependency["currency"].is_null()
                        || dependency["currency"].as_str().unwrap_or_default()
                            == canonical_mapping_text(&target.currency_code));
                let exact_unique_key_conflict = target_attr_text(
                    &subject.source_display_metadata["proposed_target_attributes"],
                    "account_number",
                ) == Some(target.account_number.as_str());
                candidates.push(CollisionCandidate {
                    id: target.id,
                    exact,
                    exact_unique_key_conflict,
                    strong_key: !source_number.is_empty() && source_number == target_number,
                    active: target.is_active,
                    matched_fields: matched,
                    summary: bounded_summary_text(&format!("{} · {}", target.account_number, target.name)),
                });
            }
        }
        "party" => {
            let source_name = dependency["name"].as_str().unwrap_or_default();
            let source_type = dependency["party_type"].as_str().unwrap_or_default();
            let source_tax = dependency["tax_id"].as_str().unwrap_or_default();
            let name_key = format!("{}\u{0}{}", source_type, source_name);
            let tax_key = format!("{}\u{0}{}", source_type, source_tax);
            let (indices, was_truncated) = collision_row_indices(
                (!source_tax.is_empty())
                    .then(|| targets.party_tax_id_index.get(&tax_key))
                    .flatten(),
                (!source_name.is_empty())
                    .then(|| targets.party_name_index.get(&name_key))
                    .flatten(),
            );
            truncated |= was_truncated;
            for index in indices {
                let target = &targets.parties[index];
                if canonical_mapping_text(&target.party_type) != source_type {
                    continue;
                }
                let target_name = canonical_mapping_text(&target.name);
                let target_tax = canonical_mapping_text(target.tax_id.as_deref().unwrap_or_default());
                let mut matched = Vec::new();
                if !source_tax.is_empty() && source_tax == target_tax {
                    matched.push("tax_id");
                }
                if !source_name.is_empty() && source_name == target_name {
                    matched.push("name");
                }
                let exact = source_name == target_name
                    && (source_tax.is_empty() || source_tax == target_tax)
                    && contact_matches(
                        dependency["contact_identity"]["email"].as_str().unwrap_or_default(),
                        target.email.as_deref(),
                    )
                    && contact_matches(
                        dependency["contact_identity"]["phone"].as_str().unwrap_or_default(),
                        target.phone.as_deref(),
                    );
                candidates.push(CollisionCandidate {
                    id: target.id,
                    exact,
                    exact_unique_key_conflict: false,
                    strong_key: !source_tax.is_empty() && source_tax == target_tax,
                    active: target.is_active,
                    matched_fields: matched,
                    summary: bounded_summary_text(&format!("{} · {}", target.party_type, target.name)),
                });
            }
        }
        "tax_code" => {
            let source_code = dependency["code"].as_str().unwrap_or_default();
            let source_name = dependency["name"].as_str().unwrap_or_default();
            let (indices, was_truncated) = collision_row_indices(
                (!source_code.is_empty())
                    .then(|| targets.tax_code_index.get(source_code))
                    .flatten(),
                (!source_name.is_empty())
                    .then(|| targets.tax_name_index.get(source_name))
                    .flatten(),
            );
            truncated |= was_truncated;
            for index in indices {
                let target = &targets.tax_codes[index];
                let target_code = canonical_mapping_text(&target.code);
                let target_name = canonical_mapping_text(&target.name);
                let mut matched = Vec::new();
                if !source_code.is_empty() && source_code == target_code {
                    matched.push("code");
                }
                if !source_name.is_empty() && source_name == target_name {
                    matched.push("name");
                }
                let exact = (!source_code.is_empty() || !source_name.is_empty())
                    && (source_code.is_empty() || source_code == target_code)
                    && (source_name.is_empty() || source_name == target_name)
                    && dependency["type"].as_str().unwrap_or_default() == canonical_mapping_text(&target.tax_type)
                    && dependency["rate"].as_str().unwrap_or_default() == canonical_decimal_text(&target.rate)
                    && optional_text_matches(
                        dependency["atc_code"].as_str().unwrap_or_default(),
                        target.atc_code.as_deref(),
                    )
                    && optional_text_matches(
                        dependency["vat_classification"].as_str().unwrap_or_default(),
                        target.vat_classification.as_deref(),
                    )
                    && optional_text_matches(
                        dependency["effective_from"].as_str().unwrap_or_default(),
                        Some(target.effective_from.to_string()).as_deref(),
                    )
                    && optional_text_matches(
                        dependency["effective_to"].as_str().unwrap_or_default(),
                        target.effective_to.map(|date| date.to_string()).as_deref(),
                    );
                let exact_unique_key_conflict =
                    target_attr_text(&subject.source_display_metadata["proposed_target_attributes"], "code")
                        == Some(target.code.as_str());
                candidates.push(CollisionCandidate {
                    id: target.id,
                    exact,
                    exact_unique_key_conflict,
                    strong_key: !source_code.is_empty() && source_code == target_code,
                    active: target.is_active,
                    matched_fields: matched,
                    summary: bounded_summary_text(&format!("{} · {}", target.code, target.name)),
                });
            }
        }
        "dimension" => {
            let source_type = dependency["dimension_type"].as_str().unwrap_or_default();
            let source_code = dependency["code"].as_str().unwrap_or_default();
            let source_name = dependency["name"].as_str().unwrap_or_default();
            let code_key = format!("{}\u{0}{}", source_type, source_code);
            let name_key = format!("{}\u{0}{}", source_type, source_name);
            let (indices, was_truncated) = collision_row_indices(
                (!source_code.is_empty())
                    .then(|| targets.dimension_code_index.get(&code_key))
                    .flatten(),
                (!source_name.is_empty())
                    .then(|| targets.dimension_name_index.get(&name_key))
                    .flatten(),
            );
            truncated |= was_truncated;
            for index in indices {
                let target = &targets.dimensions[index];
                if canonical_mapping_text(&target.dimension_type) != source_type {
                    continue;
                }
                let target_code = canonical_mapping_text(&target.code);
                let target_name = canonical_mapping_text(&target.name);
                let mut matched = Vec::new();
                if !source_code.is_empty() && source_code == target_code {
                    matched.push("code");
                }
                if !source_name.is_empty() && source_name == target_name {
                    matched.push("name");
                }
                let exact = (!source_code.is_empty() || !source_name.is_empty())
                    && (source_code.is_empty() || source_code == target_code)
                    && (source_name.is_empty() || source_name == target_name);
                let attrs = &subject.source_display_metadata["proposed_target_attributes"];
                let exact_unique_key_conflict = target_attr_text(attrs, "dimension_type")
                    == Some(target.dimension_type.as_str())
                    && target_attr_text(attrs, "code") == Some(target.code.as_str());
                candidates.push(CollisionCandidate {
                    id: target.id,
                    exact,
                    exact_unique_key_conflict,
                    strong_key: !source_code.is_empty() && source_code == target_code,
                    active: target.is_active,
                    matched_fields: matched,
                    summary: bounded_summary_text(&format!(
                        "{} · {} · {}",
                        target.dimension_type, target.code, target.name
                    )),
                });
            }
        }
        "financial_account" => {
            let source_mask = dependency["account_mask"].as_str().unwrap_or_default();
            let source_ledger = dependency["ledger_account_key"].as_str().unwrap_or_default();
            let source_name = dependency["name"].as_str().unwrap_or_default();
            let source_institution = dependency["institution_name"].as_str().unwrap_or_default();
            let name_key = format!("{}\u{0}{}", source_institution, source_name);
            let (ledger_or_mask_indices, was_truncated) = collision_row_indices(
                (!source_mask.is_empty())
                    .then(|| targets.financial_mask_index.get(source_mask))
                    .flatten(),
                (!source_ledger.is_empty())
                    .then(|| targets.financial_ledger_index.get(source_ledger))
                    .flatten(),
            );
            truncated |= was_truncated;
            let (name_indices, was_truncated) = collision_row_indices(
                (!source_name.is_empty())
                    .then(|| targets.financial_name_index.get(&name_key))
                    .flatten(),
                None,
            );
            truncated |= was_truncated;
            let mut indices = BTreeSet::new();
            indices.extend(ledger_or_mask_indices);
            indices.extend(name_indices);
            for index in indices {
                let target = &targets.financial_accounts[index];
                let target_mask = canonical_mapping_text(target.account_mask.as_deref().unwrap_or_default());
                let target_ledger = canonical_mapping_text(&target.ledger_account_key);
                let target_name = canonical_mapping_text(&target.name);
                let target_institution = canonical_mapping_text(target.institution_name.as_deref().unwrap_or_default());
                let mut matched = Vec::new();
                if !source_mask.is_empty() && source_mask == target_mask {
                    matched.push("account_mask");
                }
                if !source_ledger.is_empty() && source_ledger == target_ledger {
                    matched.push("ledger_account_key");
                }
                if !source_name.is_empty() && source_name == target_name {
                    matched.push("name");
                }
                let exact = (!source_ledger.is_empty() || !source_mask.is_empty())
                    && (source_ledger.is_empty() || source_ledger == target_ledger)
                    && (source_mask.is_empty() || source_mask == target_mask)
                    && source_name == target_name
                    && (source_institution.is_empty() || source_institution == target_institution)
                    && dependency["account_kind"].as_str().unwrap_or_default()
                        == canonical_mapping_text(&target.account_kind)
                    && dependency["currency"].as_str().unwrap_or_default()
                        == canonical_mapping_text(&target.currency_code);
                candidates.push(CollisionCandidate {
                    id: target.id,
                    exact,
                    exact_unique_key_conflict: false,
                    strong_key: (!source_mask.is_empty() && source_mask == target_mask)
                        || (!source_ledger.is_empty() && source_ledger == target_ledger),
                    active: target.is_active,
                    matched_fields: matched,
                    summary: bounded_summary_text(&format!(
                        "{} · {}",
                        target.institution_name.as_deref().unwrap_or("financial account"),
                        target.name
                    )),
                });
            }
        }
        _ => {}
    }
    candidates.sort_by_key(|candidate| candidate.id);
    (candidates, truncated)
}

fn contact_matches(source: &str, target: Option<&str>) -> bool {
    source.is_empty() || source == canonical_mapping_text(target.unwrap_or_default())
}

fn optional_text_matches(source: &str, target: Option<&str>) -> bool {
    source.is_empty() || source == canonical_mapping_text(target.unwrap_or_default())
}

#[derive(db::FromRow)]
struct MappingStateRow {
    id: Uuid,
    current_mapping_id: Uuid,
    status: String,
    current_dependency_input_sha256: String,
    current_mapping_version: i32,
    current_proposal_version: Option<String>,
}

async fn load_mapping_state(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<Option<MappingStateRow>> {
    db::query!(
        "SELECT state.id, state.current_mapping_id, state.status, state.current_dependency_input_sha256,
                current.mapping_version AS current_mapping_version,
                current.evidence_metadata->>'proposal_version' AS current_proposal_version
         FROM migration_mapping_states state
         JOIN migration_mappings current
           ON current.workspace_id = state.workspace_id
          AND current.id = state.current_mapping_id
         WHERE state.workspace_id = {workspace_id}
           AND state.root_batch_id = {root_batch_id}
           AND state.subject_type = {subject_type}
           AND state.subject_key = {subject_key}
         FOR NO KEY UPDATE OF state"
    )
    .select_one_as()
    .await
}

struct MappingVersionInsert<'a> {
    workspace_id: Uuid,
    root_batch_id: Uuid,
    introduced_batch_id: Uuid,
    subject: &'a MappingSubject,
    proposal: &'a MappingProposal,
    mapping_version: i32,
    supersedes_mapping_id: Option<Uuid>,
    actor_user_id: i64,
    existing_state_id: Option<Uuid>,
    state_status_override: Option<String>,
}

async fn insert_mapping_version(input: MappingVersionInsert<'_>) -> laravel::Result<Uuid> {
    let MappingVersionInsert {
        workspace_id,
        root_batch_id,
        introduced_batch_id,
        subject,
        proposal,
        mapping_version,
        supersedes_mapping_id,
        actor_user_id,
        existing_state_id,
        state_status_override,
    } = input;
    let mapping_id = str::uuid();
    let correlation_id = str::uuid();
    let subject_type = subject.subject_type.as_str();
    let subject_key = subject.subject_key.as_str();
    let subject_object_identity_id = subject.subject_object_identity_id;
    let source_display_metadata = subject.source_display_metadata.clone();
    let dependency_input = subject.dependency_input_json.clone();
    let dependency_hash = subject.dependency_input_sha256.as_str();
    let proposed_target_type = proposal.proposed_target_type.as_deref();
    let proposed_target_id = proposal.proposed_target_id;
    let decision_action = proposal.decision_action.as_str();
    let status = proposal.status.as_str();
    let state_status = state_status_override.as_deref().unwrap_or(status);
    let confidence = proposal.confidence_basis_points;
    let evidence = proposal.evidence_metadata.clone();
    let reason = proposal.resolution_reason.as_deref();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, source_display_metadata, dependency_input_json, dependency_input_sha256,
             proposed_target_type, proposed_target_id, decision_action, status, confidence_basis_points,
             evidence_metadata, resolution_reason, mapping_version, supersedes_mapping_id,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {mapping_id}, {workspace_id}, {root_batch_id}, {introduced_batch_id}, {subject_type}, {subject_key},
             {subject_object_identity_id}, {source_display_metadata}, {dependency_input}, {dependency_hash},
             {proposed_target_type}, {proposed_target_id}, {decision_action}, {status}, {confidence},
             {evidence}, {reason}, {mapping_version}, {supersedes_mapping_id},
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;

    if mapping_version == 1 {
        let state_id = str::uuid();
        db::query!(
            "INSERT INTO migration_mapping_states (
                 id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
                 status, current_dependency_input_sha256, version, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {state_id}, {workspace_id}, {root_batch_id}, {subject_type}, {subject_key}, {mapping_id},
                 {status}, {dependency_hash}, 1, 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
    } else {
        let state_id =
            existing_state_id.ok_or_else(|| laravel::Error::msg("mapping state missing for version refresh"))?;
        let updated: Option<Uuid> = db::query!(
            "UPDATE migration_mapping_states
             SET current_mapping_id = {mapping_id}, status = {state_status}, current_dependency_input_sha256 = {dependency_hash},
                 version = version + 1, actor_type = 'user', actor_user_id = {actor_user_id}, correlation_id = {correlation_id}, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {state_id}
             RETURNING id"
        )
        .scalar()
        .await?;
        if updated.is_none() {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "migration mapping state changed concurrently",
            ));
        }
    }
    Ok(mapping_id)
}

#[derive(db::FromRow)]
struct MappingRow {
    root_batch_id: Uuid,
    introduced_batch_id: Uuid,
    subject_type: String,
    subject_key: String,
    subject_object_identity_id: Option<Uuid>,
    source_display_metadata: Value,
    dependency_input_json: Value,
    dependency_input_sha256: String,
    proposed_target_type: Option<String>,
    confidence_basis_points: Option<i32>,
    evidence_metadata: Value,
    mapping_version: i32,
}

async fn load_mapping(workspace_id: Uuid, mapping_id: Uuid) -> laravel::Result<MappingRow> {
    db::query!(
        "SELECT root_batch_id, introduced_batch_id, subject_type, subject_key, subject_object_identity_id,
                source_display_metadata, dependency_input_json, dependency_input_sha256, proposed_target_type,
                confidence_basis_points, evidence_metadata, mapping_version
         FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration mapping not found"))
}

fn validate_signoff_input(input: &MappingSignoffInput) -> laravel::Result<()> {
    if input.expected_mapping_version < 1 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected_mapping_version must be at least 1",
        ));
    }
    if input.expected_dependency_input_sha256.len() != 64
        || !input
            .expected_dependency_input_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte.is_ascii_digit())
        || input
            .expected_dependency_input_sha256
            .bytes()
            .any(|byte| byte.is_ascii_uppercase())
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected_dependency_input_sha256 must be a lowercase SHA-256 hex digest",
        ));
    }
    if input.decision_type.len() > 32
        || input
            .decision_target_type
            .as_deref()
            .is_some_and(|value| value.len() > 64)
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "decision type fields exceed bounded evidence size",
        ));
    }
    if !matches!(
        input.decision_type.as_str(),
        "create_new" | "reuse_existing" | "quarantine" | "reject"
    ) {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "decision_type must be create_new, reuse_existing, quarantine, or reject",
        ));
    }
    if input.idempotency_key.trim().is_empty()
        || input.idempotency_key.len() > 256
        || input.idempotency_key.chars().any(char::is_control)
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "idempotency_key is required, must be at most 256 bytes, and cannot contain control characters",
        ));
    }
    if input
        .resolution_reason
        .as_deref()
        .is_some_and(|value| value.len() > 2048 || value.chars().any(char::is_control))
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "resolution_reason must be at most 2048 bytes and contain no control characters",
        ));
    }
    if input
        .accountant_note
        .as_deref()
        .is_some_and(|value| value.len() > MAX_ACCOUNTANT_NOTE_BYTES || value.chars().any(char::is_control))
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "accountant_note must be at most 8192 bytes and contain no control characters",
        ));
    }
    if let Some(evidence) = &input.decision_evidence_json
        && (!evidence.is_object() || evidence.to_string().len() > 8192 || !exact_decision_evidence(evidence, 0))
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "decision_evidence_json must be a bounded exact JSON object; decimal values must be strings",
        ));
    }
    Ok(())
}

fn exact_decision_evidence(value: &Value, depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::Number(_) => false,
        Value::String(value) => !value.chars().any(char::is_control),
        Value::Array(values) => values.iter().all(|value| exact_decision_evidence(value, depth + 1)),
        Value::Object(values) => values.iter().all(|(key, value)| {
            !key.is_empty()
                && key.len() <= 256
                && !key.chars().any(char::is_control)
                && exact_decision_evidence(value, depth + 1)
        }),
    }
}

fn signoff_request_sha256(
    input: &MappingSignoffInput,
    mapping: &MappingRow,
    note_hash: Option<&str>,
    actor_capability: &str,
) -> String {
    dependency_input_sha256(&json!({
        "actor_capability": actor_capability,
        "actor_user_id": input.actor_user_id,
        "decision_target_id": input.decision_target_id,
        "decision_target_type": input.decision_target_type,
        "decision_evidence_json": input.decision_evidence_json,
        "decision_type": input.decision_type,
        "expected_dependency_input_sha256": input.expected_dependency_input_sha256,
        "expected_mapping_version": input.expected_mapping_version,
        "idempotency_key": input.idempotency_key,
        "mapping_chain": {
            "root_batch_id": mapping.root_batch_id,
            "subject_key": mapping.subject_key,
            "subject_type": mapping.subject_type,
        },
        "note_sha256": note_hash,
        "resolution_reason": input.resolution_reason,
    }))
}

enum SignoffReplay {
    Exact(MappingSignoffResult),
    Conflict,
}

async fn find_signoff_replay(
    workspace_id: Uuid,
    mapping: &MappingRow,
    idempotency_key: &str,
    request_hash: &str,
) -> laravel::Result<Option<SignoffReplay>> {
    let rows: Vec<SignoffReplayRow> = db::query!(
        "SELECT id, mapping_version, status, dependency_input_sha256, evidence_metadata
         FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND root_batch_id = {mapping.root_batch_id}
           AND subject_type = {mapping.subject_type}
           AND subject_key = {mapping.subject_key}
         ORDER BY mapping_version ASC"
    )
    .select_as()
    .await?;
    let mut saw_key = false;
    for row in rows {
        if row.evidence_metadata["signoff_idempotency_key"].as_str() != Some(idempotency_key) {
            continue;
        }
        saw_key = true;
        if row.evidence_metadata["signoff_request_sha256"].as_str() != Some(request_hash) {
            continue;
        }
        let decision: Option<SignoffDecisionRow> = db::query!(
            "SELECT id, decision_sha256 FROM migration_mapping_decisions
             WHERE workspace_id = {workspace_id} AND mapping_id = {row.id}
             ORDER BY created_at ASC LIMIT 1"
        )
        .select_one_as()
        .await?;
        let Some(decision) = decision else {
            return Err(laravel::Error::msg(
                "signed mapping is missing immutable decision evidence",
            ));
        };
        let state_id: Uuid = db::query!(
            "SELECT id FROM migration_mapping_states
             WHERE workspace_id = {workspace_id}
               AND root_batch_id = {mapping.root_batch_id}
               AND subject_type = {mapping.subject_type}
               AND subject_key = {mapping.subject_key}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("mapping state missing for signoff replay"))?;
        return Ok(Some(SignoffReplay::Exact(MappingSignoffResult {
            mapping_id: row.id,
            decision_id: decision.id,
            state_id,
            subject_type: mapping.subject_type.clone(),
            subject_key: mapping.subject_key.clone(),
            status: row.status,
            mapping_version: row.mapping_version,
            decision_sha256: decision.decision_sha256,
            dependency_input_sha256: row.dependency_input_sha256,
            idempotent_replay: true,
        })));
    }
    Ok(saw_key.then_some(SignoffReplay::Conflict))
}

#[derive(db::FromRow)]
struct SignoffReplayRow {
    id: Uuid,
    mapping_version: i32,
    status: String,
    dependency_input_sha256: String,
    evidence_metadata: Value,
}

#[derive(db::FromRow)]
struct SignoffDecisionRow {
    id: Uuid,
    decision_sha256: String,
}

async fn validate_signoff_decision(
    input: &MappingSignoffInput,
    mapping: &MappingRow,
) -> laravel::Result<Option<Value>> {
    match input.decision_type.as_str() {
        "create_new" => {
            if input.decision_target_type.is_some() || input.decision_target_id.is_some() {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "create_new signoff cannot reference an existing target",
                ));
            }
            if mapping.subject_object_identity_id.is_some()
                && mapping.dependency_input_json["presence_state"].as_str() != Some("present")
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "create_new signoff cannot use a removed, deleted, or absent source object",
                ));
            }
            let missing = missing_creation_required_fields(&mapping.subject_type, &mapping.dependency_input_json);
            if !missing.is_empty() {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "create_new signoff cannot use source evidence missing required field(s): {}",
                        missing.join(",")
                    ),
                ));
            }
            let invalid = invalid_target_copied_attributes(
                &mapping.subject_type,
                &mapping.source_display_metadata["proposed_target_attributes"],
            );
            if !invalid.is_empty() {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "create_new signoff cannot apply invalid target-copied attribute(s): {}",
                        invalid.join(",")
                    ),
                ));
            }
            validate_create_target_applicability(input.workspace_id, mapping).await?;
        }
        "reuse_existing" => {
            if matches!(mapping.subject_type.as_str(), "currency" | "opening_balance_policy") {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "policy mappings cannot reuse a typed reference-data target",
                ));
            }
            if input.decision_target_type.as_deref() != Some(mapping.subject_type.as_str())
                || input.decision_target_id.is_none()
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "reuse_existing signoff requires decision_target_type matching the mapping subject and decision_target_id",
                ));
            }
            let target_id = input.decision_target_id.expect("target id checked above");
            let target = load_target_snapshot(input.workspace_id, &mapping.subject_type, target_id).await?;
            let Some((snapshot, active)) = target else {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "reuse target does not exist in this workspace",
                ));
            };
            if !active {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "reuse target must be active in this workspace",
                ));
            }
            validate_target_compatibility(mapping, &snapshot)?;
            validate_policy_evidence(input, mapping)?;
            return Ok(Some(snapshot));
        }
        "quarantine" | "reject" => {
            if input.decision_target_type.is_some() || input.decision_target_id.is_some() {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "quarantine and reject signoff cannot reference a target",
                ));
            }
        }
        _ => unreachable!(),
    }
    validate_policy_evidence(input, mapping)?;
    Ok(None)
}

fn validate_policy_evidence(input: &MappingSignoffInput, mapping: &MappingRow) -> laravel::Result<()> {
    if mapping.subject_type == "tax_code" && matches!(input.decision_type.as_str(), "create_new" | "reuse_existing") {
        let Some(evidence) = input.decision_evidence_json.as_ref().and_then(Value::as_object) else {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "tax/BIR mapping approval requires explicit BIR tax treatment evidence",
            ));
        };
        let valid = evidence
            .get("bir_tax_treatment")
            .and_then(Value::as_str)
            .is_some_and(|value| {
                !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
            });
        if !valid {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "tax/BIR mapping approval evidence requires a non-empty bounded bir_tax_treatment",
            ));
        }
    }

    if mapping.subject_type == "opening_balance_policy" && input.decision_type == "create_new" {
        let Some(evidence) = input.decision_evidence_json.as_ref().and_then(Value::as_object) else {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "opening-balance approval requires explicit controlled-opening journal and period-lock evidence",
            ));
        };
        for key in [
            "opening_balance_date_basis",
            "opening_balance_equity_treatment",
            "period_lock_policy",
        ] {
            let valid = evidence.get(key).and_then(Value::as_str).is_some_and(|value| {
                !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
            });
            if !valid {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "opening-balance approval evidence requires non-empty bounded opening_balance_date_basis, opening_balance_equity_treatment, and period_lock_policy",
                ));
            }
        }
    }

    let requires_evidence =
        mapping.evidence_metadata["currency_policy"]["requires_explicit_rate_and_rounding_evidence"]
            .as_bool()
            .unwrap_or(false);
    if mapping.subject_type != "currency" || input.decision_type != "create_new" || !requires_evidence {
        return Ok(());
    }
    let Some(evidence) = input.decision_evidence_json.as_ref().and_then(Value::as_object) else {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "foreign currency approval requires explicit rate, source/home amount, and rounding policy evidence",
        ));
    };
    for key in [
        "rate_source",
        "source_amount_basis",
        "home_amount_basis",
        "rounding_policy",
    ] {
        let valid = evidence.get(key).and_then(Value::as_str).is_some_and(|value| {
            !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
        });
        if !valid {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "foreign currency approval evidence requires non-empty bounded rate_source, source_amount_basis, home_amount_basis, and rounding_policy",
            ));
        }
    }
    Ok(())
}

fn build_target_diff(
    input: &MappingSignoffInput,
    mapping: &MappingRow,
    reuse_target: Option<Value>,
) -> laravel::Result<Value> {
    let mut diff = match input.decision_type.as_str() {
        "create_new" => json!({
            "action": "create_new",
            "source_attributes": mapping.source_display_metadata["proposed_target_attributes"].clone(),
        }),
        "reuse_existing" => {
            let Some(snapshot) = reuse_target else {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "reuse target does not exist in this workspace",
                ));
            };
            json!({
                "action": "reuse_existing",
                "source_attributes": mapping.source_display_metadata["proposed_target_attributes"].clone(),
                "target": snapshot,
            })
        }
        decision => json!({
            "action": decision,
            "reason": input.resolution_reason,
        }),
    };
    diff["decision_evidence"] = input.decision_evidence_json.clone().unwrap_or(Value::Null);
    if diff.to_string().len() > 131072 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "canonical mapping target diff exceeds the bounded evidence size",
        ));
    }
    Ok(diff)
}

async fn load_target_snapshot_with_lock(
    workspace_id: Uuid,
    target_type: &str,
    target_id: Uuid,
    lock_rows: bool,
) -> laravel::Result<Option<(Value, bool)>> {
    match target_type {
        "account" => {
            let row: Option<AccountTargetRow> = if lock_rows {
                db::query!(
                    "SELECT id, account_number, name, account_type, subtype, currency_code, is_active
                     FROM accounts WHERE workspace_id = {workspace_id} AND id = {target_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?
            } else {
                db::query!(
                    "SELECT id, account_number, name, account_type, subtype, currency_code, is_active
                     FROM accounts WHERE workspace_id = {workspace_id} AND id = {target_id}"
                )
                .select_one_as()
                .await?
            };
            Ok(row.map(|row| {
                let active = row.is_active;
                (
                    json!({
                        "id": row.id,
                        "account_number": row.account_number,
                        "account_type": row.account_type,
                        "currency_code": row.currency_code,
                        "is_active": row.is_active,
                        "name": row.name,
                        "subtype": row.subtype,
                    }),
                    active,
                )
            }))
        }
        "party" => {
            let row: Option<PartyTargetRow> = if lock_rows {
                db::query!(
                    "SELECT id, name, party_type, tax_id, email, phone, is_active
                     FROM parties WHERE workspace_id = {workspace_id} AND id = {target_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?
            } else {
                db::query!(
                    "SELECT id, name, party_type, tax_id, email, phone, is_active
                     FROM parties WHERE workspace_id = {workspace_id} AND id = {target_id}"
                )
                .select_one_as()
                .await?
            };
            Ok(row.map(|row| {
                let active = row.is_active;
                (
                    json!({
                        "email": row.email,
                        "id": row.id,
                        "is_active": row.is_active,
                        "name": row.name,
                        "party_type": row.party_type,
                        "phone": row.phone,
                        "tax_id": row.tax_id,
                    }),
                    active,
                )
            }))
        }
        "tax_code" => {
            let row: Option<TaxCodeTargetRow> = if lock_rows {
                db::query!(
                    "SELECT id, code, name, tax_type, atc_code, rate::text AS rate, vat_classification,
                            effective_from, effective_to, is_active
                     FROM tax_codes WHERE workspace_id = {workspace_id} AND id = {target_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?
            } else {
                db::query!(
                    "SELECT id, code, name, tax_type, atc_code, rate::text AS rate, vat_classification,
                            effective_from, effective_to, is_active
                     FROM tax_codes WHERE workspace_id = {workspace_id} AND id = {target_id}"
                )
                .select_one_as()
                .await?
            };
            Ok(row.map(|row| {
                let active = row.is_active;
                (
                    json!({
                        "atc_code": row.atc_code,
                        "code": row.code,
                        "effective_from": row.effective_from.to_string(),
                        "effective_to": row.effective_to.map(|date| date.to_string()),
                        "id": row.id,
                        "is_active": row.is_active,
                        "name": row.name,
                        "rate": row.rate,
                        "tax_type": row.tax_type,
                        "vat_classification": row.vat_classification,
                    }),
                    active,
                )
            }))
        }
        "dimension" => {
            let row: Option<DimensionTargetRow> = if lock_rows {
                db::query!(
                    "SELECT id, dimension_type, code, name, is_active
                     FROM dimensions WHERE workspace_id = {workspace_id} AND id = {target_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?
            } else {
                db::query!(
                    "SELECT id, dimension_type, code, name, is_active
                     FROM dimensions WHERE workspace_id = {workspace_id} AND id = {target_id}"
                )
                .select_one_as()
                .await?
            };
            Ok(row.map(|row| {
                let active = row.is_active;
                (
                    json!({
                        "code": row.code,
                        "dimension_type": row.dimension_type,
                        "id": row.id,
                        "is_active": row.is_active,
                        "name": row.name,
                    }),
                    active,
                )
            }))
        }
        "financial_account" => {
            let row: Option<FinancialAccountTargetRow> = if lock_rows {
                db::query!(
                    "SELECT financial.id, financial.account_id, financial.name, financial.institution_name,
                            financial.account_mask, financial.account_kind, financial.currency_code, financial.is_active,
                            ledger.account_number AS ledger_account_key,
                            ledger.is_active AS ledger_account_is_active
                     FROM financial_accounts financial
                     JOIN accounts ledger
                       ON ledger.workspace_id = financial.workspace_id
                      AND ledger.id = financial.account_id
                     WHERE financial.workspace_id = {workspace_id} AND financial.id = {target_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?
            } else {
                db::query!(
                    "SELECT financial.id, financial.account_id, financial.name, financial.institution_name,
                            financial.account_mask, financial.account_kind, financial.currency_code, financial.is_active,
                            ledger.account_number AS ledger_account_key,
                            ledger.is_active AS ledger_account_is_active
                     FROM financial_accounts financial
                     JOIN accounts ledger
                       ON ledger.workspace_id = financial.workspace_id
                      AND ledger.id = financial.account_id
                     WHERE financial.workspace_id = {workspace_id} AND financial.id = {target_id}"
                )
                .select_one_as()
                .await?
            };
            Ok(row.map(|row| {
                let active = row.is_active;
                (
                    json!({
                        "account_id": row.account_id,
                        "account_kind": row.account_kind,
                        "account_mask": row.account_mask,
                        "currency_code": row.currency_code,
                        "id": row.id,
                        "institution_name": row.institution_name,
                        "is_active": row.is_active,
                        "ledger_account_is_active": row.ledger_account_is_active,
                        "ledger_account_key": row.ledger_account_key,
                        "name": row.name,
                    }),
                    active,
                )
            }))
        }
        _ => Ok(None),
    }
}

async fn load_target_snapshot(
    workspace_id: Uuid,
    target_type: &str,
    target_id: Uuid,
) -> laravel::Result<Option<(Value, bool)>> {
    load_target_snapshot_with_lock(workspace_id, target_type, target_id, true).await
}

pub(crate) async fn load_reference_target_snapshot(
    workspace_id: Uuid,
    target_type: &str,
    target_id: Uuid,
) -> laravel::Result<Option<(Value, bool)>> {
    load_target_snapshot_with_lock(workspace_id, target_type, target_id, true).await
}

pub(crate) async fn load_reference_target_snapshot_for_read(
    workspace_id: Uuid,
    target_type: &str,
    target_id: Uuid,
) -> laravel::Result<Option<(Value, bool)>> {
    load_target_snapshot_with_lock(workspace_id, target_type, target_id, false).await
}

async fn validate_create_target_applicability(workspace_id: Uuid, mapping: &MappingRow) -> laravel::Result<()> {
    let attrs = &mapping.source_display_metadata["proposed_target_attributes"];
    if mapping.subject_type == "party" {
        let (Some(party_type), Some(name)) = (target_attr_text(attrs, "party_type"), target_attr_text(attrs, "name"))
        else {
            return Ok(());
        };
        if active_party_duplicate_exists(workspace_id, party_type, name, target_attr_text(attrs, "tax_id")).await? {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "create_new signoff cannot apply duplicate active party target evidence",
            ));
        }
        return Ok(());
    }
    let (exists, key) = match mapping.subject_type.as_str() {
        "account" => {
            let Some(account_number) = target_attr_text(attrs, "account_number") else {
                return Ok(());
            };
            (
                db::query!(
                    "SELECT EXISTS(
                        SELECT 1 FROM accounts
                        WHERE workspace_id = {workspace_id} AND account_number = {account_number}
                    )"
                )
                .scalar::<bool>()
                .await?
                .unwrap_or(false),
                "account_number",
            )
        }
        "tax_code" => {
            let Some(code) = target_attr_text(attrs, "code") else {
                return Ok(());
            };
            (
                db::query!(
                    "SELECT EXISTS(
                        SELECT 1 FROM tax_codes
                        WHERE workspace_id = {workspace_id} AND code = {code}
                    )"
                )
                .scalar::<bool>()
                .await?
                .unwrap_or(false),
                "code",
            )
        }
        "dimension" => {
            let (Some(dimension_type), Some(code)) = (
                target_attr_text(attrs, "dimension_type"),
                target_attr_text(attrs, "code"),
            ) else {
                return Ok(());
            };
            (
                db::query!(
                    "SELECT EXISTS(
                        SELECT 1 FROM dimensions
                        WHERE workspace_id = {workspace_id} AND dimension_type = {dimension_type} AND code = {code}
                    )"
                )
                .scalar::<bool>()
                .await?
                .unwrap_or(false),
                "dimension_type+code",
            )
        }
        "financial_account" => {
            let Some(ledger_account_key) = target_attr_text(attrs, "ledger_account_key") else {
                return Ok(());
            };
            (
                financial_account_exists_for_canonical_ledger_key(workspace_id, ledger_account_key).await?,
                "ledger_account_key",
            )
        }
        _ => return Ok(()),
    };
    if exists {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "create_new signoff cannot apply target-copied unique key that already exists in Books reference data: {key}"
            ),
        ));
    }
    Ok(())
}

async fn financial_account_exists_for_canonical_ledger_key(
    workspace_id: Uuid,
    ledger_account_key: &str,
) -> laravel::Result<bool> {
    let canonical_key = canonical_mapping_text(ledger_account_key);
    let rows: Vec<FinancialLedgerAccountNumberRow> = db::query!(
        "SELECT ledger.account_number
         FROM financial_accounts financial
         JOIN accounts ledger
           ON ledger.workspace_id = financial.workspace_id
          AND ledger.id = financial.account_id
         WHERE financial.workspace_id = {workspace_id}"
    )
    .select_as()
    .await?;
    Ok(rows
        .into_iter()
        .any(|row| canonical_mapping_text(&row.account_number) == canonical_key))
}

#[derive(db::FromRow)]
struct FinancialLedgerAccountNumberRow {
    account_number: String,
}

fn validate_target_compatibility(mapping: &MappingRow, target: &Value) -> laravel::Result<()> {
    let dependency = &mapping.dependency_input_json;
    match mapping.subject_type.as_str() {
        "account" => {
            let source_currency = dependency["currency"].as_str().unwrap_or_default();
            if !source_currency.is_empty()
                && source_currency != canonical_mapping_text(target["currency_code"].as_str().unwrap_or_default())
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "account reuse target currency does not match the source account dependency evidence",
                ));
            }
        }
        "party" => {
            if dependency["party_type"].as_str().unwrap_or_default()
                != canonical_mapping_text(target["party_type"].as_str().unwrap_or_default())
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "party reuse target type does not match the source party dependency evidence",
                ));
            }
        }
        "dimension"
            if dependency["dimension_type"].as_str().unwrap_or_default()
                != canonical_mapping_text(target["dimension_type"].as_str().unwrap_or_default()) =>
        {
            return Err(laravel::abort_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "dimension reuse target type does not match the source dimension dependency evidence",
            ));
        }
        "financial_account" => {
            if dependency["currency"].as_str().unwrap_or_default()
                != canonical_mapping_text(target["currency_code"].as_str().unwrap_or_default())
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "financial-account reuse target currency does not match the source dependency evidence",
                ));
            }
            if dependency["account_kind"].as_str().unwrap_or_default()
                != canonical_mapping_text(target["account_kind"].as_str().unwrap_or_default())
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "financial-account reuse target kind does not match the source dependency evidence",
                ));
            }
            if dependency["ledger_account_key"].as_str().unwrap_or_default()
                != canonical_mapping_text(target["ledger_account_key"].as_str().unwrap_or_default())
            {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "financial-account reuse target ledger account does not match the source dependency evidence",
                ));
            }
            if target["ledger_account_is_active"].as_bool() != Some(true) {
                return Err(laravel::abort_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "financial-account reuse target ledger account must be active",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

#[derive(db::FromRow)]
struct MappingListRow {
    state_id: Uuid,
    mapping_id: Uuid,
    root_batch_id: Uuid,
    introduced_batch_id: Uuid,
    subject_type: String,
    subject_key: String,
    subject_object_identity_id: Option<Uuid>,
    source_display_metadata: Value,
    dependency_input_json: Value,
    dependency_input_sha256: String,
    proposed_target_type: Option<String>,
    proposed_target_id: Option<Uuid>,
    decision_action: Option<String>,
    status: String,
    mapping_version: i32,
    confidence_basis_points: Option<i32>,
    evidence_metadata: Value,
    resolution_reason: Option<String>,
}

#[derive(db::FromRow)]
struct MappingDecisionRow {
    decision_id: Uuid,
    decision_sha256: String,
    decision_type: String,
    decision_target_type: Option<String>,
    decision_target_id: Option<Uuid>,
    target_diff_json: Value,
    actor_capability: String,
    signed_off_by: i64,
    signed_off_at: laravel::time::Timestamp,
    accountant_note_sha256: Option<String>,
}
