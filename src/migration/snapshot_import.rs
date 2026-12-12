use laravel::db;
use laravel::http::StatusCode;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::migration::dependency_input_sha256;
use crate::migration::file_import::{
    MAX_QBO_UPLOAD_BYTES, ParsedObject, QBO_FILE_NORMALIZER_VERSION, QBO_FILE_PARSER_VERSION, parse_qbo_export,
};

#[derive(Debug, Clone)]
pub struct MigrationSnapshotImportInput {
    pub workspace_id: Uuid,
    pub actor_user_id: i64,
    pub filename: String,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
    pub idempotency_key: String,
    pub migration_mode: String,
    pub cutoff_date: Date,
    pub source_product_region: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MigrationSnapshotImportResult {
    pub batch_id: Uuid,
    pub artifact_id: Uuid,
    pub operation_id: Uuid,
    pub status: String,
    pub idempotent_replay: bool,
    pub artifact_kind: String,
    pub object_count: i64,
    pub quarantined_count: i64,
    pub skipped_non_goal_count: i64,
    pub payload_sha256: String,
    pub canonical_snapshot_sha256: String,
    pub parser_version: String,
    pub normalization_version: String,
}

pub struct MigrationSnapshotImportService;

impl MigrationSnapshotImportService {
    /// Must run inside `with_workspace_context`: the import is one tenant transaction,
    /// and its idempotency advisory lock is transaction-scoped.
    pub async fn import(input: MigrationSnapshotImportInput) -> laravel::Result<MigrationSnapshotImportResult> {
        validate_input(&input)?;
        let workspace_id = input.workspace_id;
        revalidate_actor_role(workspace_id, input.actor_user_id).await?;
        let payload_sha256 = hex::encode(Sha256::digest(&input.bytes));
        let lock_key = format!("migration-file-import:{workspace_id}:{}", input.idempotency_key);
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;

        let batch_config = json!({
            "content_type": input.content_type,
            "cutoff_date": input.cutoff_date.to_string(),
            "filename": input.filename,
            "import_lane": "file_export",
            "migration_mode": input.migration_mode,
            "payload_sha256": payload_sha256,
            "source_product_region": input.source_product_region,
        });
        let batch_config_sha256 = dependency_input_sha256(&batch_config);

        if let Some(existing) = find_batch_by_idempotency(workspace_id, &input.idempotency_key).await? {
            if existing.batch_config_sha256 != batch_config_sha256 {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "migration_import_idempotency_conflict: idempotency key was already used with different immutable import input",
                ));
            }
            return load_import_result(workspace_id, existing.id, true).await;
        }

        enforce_empty_workspace(workspace_id).await?;
        transition_workspace_to_migration_trial(workspace_id, input.actor_user_id).await?;
        let preview = parse_qbo_export(&input.filename, input.content_type.as_deref(), &input.bytes)
            .map_err(|message| laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message))?;

        let preview_canonical_snapshot_sha256 = preview.canonical_snapshot_sha256.clone();
        let workspace_settings = load_workspace_settings(workspace_id).await?;
        let batch_id = str::uuid();
        let batch_correlation_id = str::uuid();
        let migration_mode = input.migration_mode.as_str();
        let cutoff_date = input.cutoff_date;
        let actor_user_id = input.actor_user_id;
        let source_product_region = input.source_product_region.clone();
        db::query!(
            "INSERT INTO migration_batches (
                 id, workspace_id, batch_kind, parent_batch_id, root_batch_id, source_system,
                 source_product_region, import_lane, migration_mode, cutoff_date,
                 operation_scope_type, operation_scope_key, functional_currency, timezone, status,
                 source_snapshot_sha256, batch_config_json, batch_config_sha256, idempotency_key,
                 correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {batch_id}, {workspace_id}, 'initial_migration', NULL, {batch_id}, 'quickbooks_online',
                 {source_product_region}, 'file_export', {migration_mode}, {cutoff_date},
                 'whole_migration', 'whole-migration', {workspace_settings.functional_currency}, {workspace_settings.timezone}, 'received',
                 {preview_canonical_snapshot_sha256}, {batch_config}, {batch_config_sha256}, {input.idempotency_key},
                 {batch_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;

        let artifact_id = str::uuid();
        let artifact_correlation_id = str::uuid();
        let artifact_kind = preview.artifact_kind.as_str();
        let filename = input.filename.clone();
        let content_type = input.content_type.clone();
        let byte_size = input.bytes.len() as i64;
        let artifact_data = input.bytes.clone();
        let artifact_metadata = json!({
            "canonical_snapshot_sha256": preview_canonical_snapshot_sha256,
            "member_count": preview.member_count,
            "members": preview.members,
            "normalizer_version": QBO_FILE_NORMALIZER_VERSION,
        });
        db::query!(
            "INSERT INTO migration_source_artifacts (
                 id, workspace_id, batch_id, artifact_kind, filename, content_type, byte_size,
                 content_sha256, payload_sha256, data, parser_version, encryption_state,
                 redaction_state, retention_class, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {artifact_id}, {workspace_id}, {batch_id}, {artifact_kind}, {filename}, {content_type}, {byte_size},
                 {payload_sha256}, {payload_sha256}, {artifact_data}, {QBO_FILE_PARSER_VERSION}, 'plaintext_bounded',
                 'none', 'migration_evidence', {artifact_metadata}, 'user', {actor_user_id}, {artifact_correlation_id}
             )"
        )
        .insert()
        .await?;

        drop(preview);

        transition_batch(workspace_id, batch_id, "received", "normalizing", actor_user_id).await?;

        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        let request_sha256 = dependency_input_sha256(&json!({
            "artifact_id": artifact_id,
            "batch_id": batch_id,
            "operation_type": "normalize",
            "payload_sha256": payload_sha256,
        }));
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, 'normalize-initial-snapshot', 'normalize', 0,
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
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

        let parsed = parse_qbo_export(&input.filename, input.content_type.as_deref(), &input.bytes)
            .map_err(|message| laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message))?;
        if parsed.canonical_snapshot_sha256 != preview_canonical_snapshot_sha256 {
            return Err(laravel::Error::msg(
                "QBO file parser produced non-deterministic snapshot hashes across the intake replay",
            ));
        }

        for object in &parsed.objects {
            insert_object_version(workspace_id, batch_id, artifact_id, object, actor_user_id).await?;
        }

        let result = json!({
            "artifact_id": artifact_id,
            "canonical_snapshot_sha256": parsed.canonical_snapshot_sha256,
            "member_count": parsed.member_count,
            "object_count": parsed.object_count,
            "parser_version": QBO_FILE_PARSER_VERSION,
            "quarantined_count": parsed.quarantined_count,
            "skipped_non_goal_count": parsed.skipped_non_goal_count,
        });
        let result_sha256 = dependency_input_sha256(&result);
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
        let next_batch_status = if parsed.object_count > 0 && parsed.quarantined_count == parsed.object_count {
            "quarantined"
        } else {
            "mapping_review"
        };
        transition_batch(workspace_id, batch_id, "normalizing", next_batch_status, actor_user_id).await?;

        load_import_result(workspace_id, batch_id, false).await
    }
}

async fn revalidate_actor_role(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    if !matches!(role.as_deref(), Some("owner" | "admin" | "accountant")) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only owner, admin, or accountant workspace members may create migration batches",
        ));
    }

    Ok(())
}

// System-generated COA/tax template rows are part of a newly initialized workspace, not
// pre-existing Books business data. Q9 is enforced here against operational writes and
// user-created reference data that can be distinguished without rejecting every new workspace.
async fn enforce_empty_workspace(workspace_id: Uuid) -> laravel::Result<()> {
    let existing_writes: i64 = db::query!(
        "SELECT
             (SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM ingestion_items WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM ingestion_envelopes WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM statement_extractions WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM proposals WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM business_rules WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM statement_lines WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM reconciliations WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM parties WHERE workspace_id = {workspace_id}) +
             (SELECT COUNT(*) FROM financial_accounts WHERE workspace_id = {workspace_id})"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    if existing_writes != 0 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "v1 QuickBooks migration imports require an empty/new workspace without existing operational or custom reference data",
        ));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct WorkspaceMigrationStateRow {
    id: Uuid,
    current_authoritative_system: String,
    migration_interaction_mode: String,
    comparison_epoch: i64,
}

async fn transition_workspace_to_migration_trial(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let state: WorkspaceMigrationStateRow = db::query!(
        "SELECT id, current_authoritative_system, migration_interaction_mode, comparison_epoch
         FROM workspace_migration_states
         WHERE workspace_id = {workspace_id}
         FOR NO KEY UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
    if state.current_authoritative_system == "quickbooks_online"
        && state.migration_interaction_mode == "migration_trial"
    {
        return Ok(());
    }
    if state.current_authoritative_system != "books" || state.migration_interaction_mode != "normal" {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "workspace authority state does not permit initial QuickBooks migration onboarding",
        ));
    }
    // Operational journal creation locks this same state row before writing. Recheck Q9 after
    // acquiring it so either this onboarding observes the winning operational write and fails,
    // or the operational writer observes migration_trial after this transaction commits.
    enforce_empty_workspace(workspace_id).await?;

    let event_id = str::uuid();
    let correlation_id = str::uuid();
    let metadata = json!({"reason": "initial QuickBooks migration import"});
    db::query!(
        "INSERT INTO workspace_migration_state_events (
             id, workspace_id, workspace_migration_state_id, event_type,
             previous_authoritative_system, next_authoritative_system,
             previous_interaction_mode, next_interaction_mode, comparison_epoch,
             metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {state.id}, 'authority_transition',
             'books', 'quickbooks_online', 'normal', 'migration_trial', {state.comparison_epoch},
             {metadata}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE workspace_migration_states
         SET current_authoritative_system = 'quickbooks_online',
             migration_interaction_mode = 'migration_trial',
             version = version + 1,
             actor_type = 'user',
             actor_user_id = {actor_user_id},
             correlation_id = {correlation_id},
             updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {state.id}"
    )
    .statement()
    .await?;
    Ok(())
}

struct WorkspaceSettings {
    functional_currency: String,
    timezone: String,
}

async fn load_workspace_settings(workspace_id: Uuid) -> laravel::Result<WorkspaceSettings> {
    #[derive(db::FromRow)]
    struct Row {
        functional_currency: String,
        timezone: String,
    }
    let row: Option<Row> = db::query!("SELECT functional_currency, timezone FROM workspaces WHERE id = {workspace_id}")
        .select_one_as()
        .await?;
    let row = row.ok_or_else(|| laravel::Error::msg("workspace missing"))?;
    Ok(WorkspaceSettings {
        functional_currency: row.functional_currency,
        timezone: row.timezone,
    })
}

fn validate_input(input: &MigrationSnapshotImportInput) -> laravel::Result<()> {
    if input.bytes.is_empty() || input.bytes.len() > MAX_QBO_UPLOAD_BYTES {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("migration import payload must be non-empty and at most {MAX_QBO_UPLOAD_BYTES} bytes"),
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
    if input.filename.trim().is_empty() || input.filename.len() > 1024 || input.filename.chars().any(char::is_control) {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "filename is required, must be at most 1024 bytes, and cannot contain control characters",
        ));
    }
    if input
        .content_type
        .as_deref()
        .is_some_and(|value| value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control))
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "content_type must be non-empty, at most 256 bytes, and contain no control characters when provided",
        ));
    }
    if input
        .source_product_region
        .as_deref()
        .is_some_and(|value| value.trim().is_empty() || value.len() > 64 || value.chars().any(char::is_control))
    {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "source_product_region must be non-empty, at most 64 bytes, and contain no control characters when provided",
        ));
    }
    if !matches!(
        input.migration_mode.as_str(),
        "full_history" | "opening_balance_plus_archive" | "opening_balance_only"
    ) {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported migration_mode",
        ));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct ExistingImportBatch {
    id: Uuid,
    batch_config_sha256: String,
}

async fn find_batch_by_idempotency(
    workspace_id: Uuid,
    idempotency_key: &str,
) -> laravel::Result<Option<ExistingImportBatch>> {
    db::query!(
        "SELECT id, batch_config_sha256
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND idempotency_key = {idempotency_key}"
    )
    .select_one_as()
    .await
}

async fn insert_object_version(
    workspace_id: Uuid,
    batch_id: Uuid,
    artifact_id: Uuid,
    object: &ParsedObject,
    actor_user_id: i64,
) -> laravel::Result<()> {
    let identity_id = str::uuid();
    let object_type = object.object_type.as_str();
    let identity_key = object.identity_key.as_str();
    db::query!(
        "INSERT INTO migration_object_identities (
             id, workspace_id, root_batch_id, introduced_batch_id, source_object_type,
             source_object_identity_key, identity_basis
         ) VALUES (
             {identity_id}, {workspace_id}, {batch_id}, {batch_id}, {object_type},
             {identity_key}, 'heuristic_file_key'
         )"
    )
    .insert()
    .await?;

    let object_id = str::uuid();
    let object_correlation_id = str::uuid();
    let payload = object.canonical_payload_json.clone();
    let payload_hash = object.payload_sha256.as_str();
    let dedupe_hash = object.dedupe_sha256.as_str();
    let parse_status = object.parse_status.as_str();
    let normalization_status = object.normalization_status.as_str();
    db::query!(
        "INSERT INTO migration_objects (
             id, workspace_id, batch_id, object_identity_id, object_version_number,
             supersedes_migration_object_id, presence_state, source_object_type, source_object_id,
             source_object_version, source_deleted_state, canonical_payload_json, payload_sha256,
             raw_artifact_id, parse_status, normalization_status, object_dedupe_sha256,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {object_id}, {workspace_id}, {batch_id}, {identity_id}, 1,
             NULL, 'present', {object_type}, NULL,
             NULL, 'unknown', {payload}, {payload_hash},
             {artifact_id}, {parse_status}, {normalization_status}, {dedupe_hash},
             'user', {actor_user_id}, {object_correlation_id}
         )"
    )
    .insert()
    .await?;

    let state_id = str::uuid();
    let state_correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_object_states (
             id, workspace_id, object_identity_id, current_migration_object_id, disposition,
             version, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {state_id}, {workspace_id}, {identity_id}, {object_id}, 'pending',
             1, 'user', {actor_user_id}, {state_correlation_id}
         )"
    )
    .insert()
    .await?;

    let normalization_event_id = str::uuid();
    let normalization_metadata = json!({
        "normalization_status": object.normalization_status,
        "parse_status": object.parse_status,
        "parser_version": QBO_FILE_PARSER_VERSION,
        "normalizer_version": QBO_FILE_NORMALIZER_VERSION,
    });
    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {normalization_event_id}, {workspace_id}, {identity_id}, {object_id}, {batch_id}, 'normalization',
             {normalization_metadata}, 'user', {actor_user_id}, {object_correlation_id}
         )"
    )
    .insert()
    .await?;

    if object.disposition != "pending" {
        let disposition = object.disposition.as_str();
        let reason = object.disposition_reason.clone();
        let event_id = str::uuid();
        let event_metadata = json!({"reason_code": object.disposition_reason});
        db::query!(
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
                 previous_disposition, next_disposition, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {identity_id}, {object_id}, {batch_id}, 'disposition_change',
                 'pending', {disposition}, {reason}, {event_metadata}, 'user', {actor_user_id}, {state_correlation_id}
             )"
        )
        .insert()
        .await?;
        let transitioned: Option<Uuid> = db::query!(
            "UPDATE migration_object_states
             SET disposition = {disposition}, exception_reason_code = {reason},
                 version = version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND object_identity_id = {identity_id}
             RETURNING id"
        )
        .scalar()
        .await?;
        if transitioned.is_none() {
            return Err(laravel::Error::msg(
                "migration object state missing for disposition transition",
            ));
        }
    }
    Ok(())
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
        return Err(laravel::Error::msg(format!(
            "migration batch {batch_id} was not in expected status {previous_status}"
        )));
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

async fn load_import_result(
    workspace_id: Uuid,
    batch_id: Uuid,
    idempotent_replay: bool,
) -> laravel::Result<MigrationSnapshotImportResult> {
    let status: String =
        db::query!("SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("migration batch missing"))?;
    let artifact_id: Uuid = db::query!(
        "SELECT id FROM migration_source_artifacts
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
         ORDER BY created_at ASC, id ASC LIMIT 1"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration source artifact missing"))?;
    let operation_id: Uuid = db::query!(
        "SELECT id FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = 'normalize-initial-snapshot'"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration normalize operation missing"))?;
    let artifact_kind: String = db::query!(
        "SELECT artifact_kind FROM migration_source_artifacts WHERE workspace_id = {workspace_id} AND id = {artifact_id}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration source artifact kind missing"))?;
    let payload_sha256: String = db::query!(
        "SELECT payload_sha256 FROM migration_source_artifacts WHERE workspace_id = {workspace_id} AND id = {artifact_id}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration source artifact hash missing"))?;
    let canonical_snapshot_sha256: String = db::query!(
        "SELECT source_snapshot_sha256 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration canonical snapshot hash missing"))?;
    let object_count: i64 = db::query!(
        "SELECT COUNT(*) FROM migration_objects WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let quarantined_count: i64 = db::query!(
        "SELECT COUNT(*) FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         WHERE states.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND states.disposition = 'quarantined'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let skipped_non_goal_count: i64 = db::query!(
        "SELECT COUNT(*) FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         WHERE states.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND states.disposition = 'skipped_non_goal'"
    )
    .scalar()
    .await?
    .unwrap_or(0);

    Ok(MigrationSnapshotImportResult {
        batch_id,
        artifact_id,
        operation_id,
        status,
        idempotent_replay,
        artifact_kind,
        object_count,
        quarantined_count,
        skipped_non_goal_count,
        payload_sha256,
        canonical_snapshot_sha256,
        parser_version: QBO_FILE_PARSER_VERSION.to_string(),
        normalization_version: QBO_FILE_NORMALIZER_VERSION.to_string(),
    })
}
