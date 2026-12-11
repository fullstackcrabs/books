use laravel::testing::prelude::*;

use app::accounting::{CoaPreset, apply_coa_preset};
use app::migration::{
    AuthoritySystem, MigrationBatchKind, MigrationBatchStatus, MigrationInteractionMode, MigrationLinkAction,
    MigrationLinkKind, MigrationOperationStatus, ParallelRunWritePolicy, TerminalChainEffect, VerificationResult,
    WorkspaceAuthorityState, batch_transition_is_valid, dependency_input_sha256, inherited_mapping_requires_reapproval,
    link_successor_is_linear, object_successor_is_linear, operation_transition_is_valid,
    post_commit_result_is_batch_verified, terminal_batch_blocks_chain,
};
use app::models::WorkspaceRole;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::str::{self, Uuid};
use serde_json::json;

fn sha(byte: u8) -> String {
    format!("{:064x}", byte)
}

async fn setup_workspace(slug: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Migration Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");

    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Migration Test Co', {slug}, 'PHP', 'Asia/Manila', {user_id})"
    )
    .insert()
    .await?;
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {user_id}, 'owner')"
    )
    .insert()
    .await?;
    apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    Ok((ws_id, user_id))
}

async fn insert_batch(
    workspace_id: Uuid,
    user_id: i64,
    kind: &str,
    parent_batch_id: Option<Uuid>,
    root_batch_id: Uuid,
    idempotency_key: &str,
) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let correlation_id = str::uuid();
    let config = json!({"scope": "test"});
    let config_hash = sha(7);
    let scope_type = match kind {
        "delta_refresh" => "bank_sync_window",
        "corrective_remediation" => "corrective_remediation",
        "final_archive" => "archive_retention",
        "cutover" => "cutover",
        _ => "whole_migration",
    };
    let scope_key = match kind {
        "delta_refresh" => "test-bank-transactions",
        "corrective_remediation" => "test-corrective-remediation",
        "final_archive" => "test-archive-retention",
        "cutover" => "test-cutover",
        _ => "whole-migration",
    };
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {id}, {workspace_id}, {kind}, {parent_batch_id}, {root_batch_id}, 'file_export', 'full_history',
             DATE '2026-11-30', {scope_type}, {scope_key}, DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 'Asia/Manila', {config}, {config_hash},
             {idempotency_key}, {correlation_id}, 'user', {user_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn insert_initial_batch(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let correlation_id = str::uuid();
    let config = json!({"scope": "test"});
    let config_hash = sha(7);
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, functional_currency, timezone, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {id}, {workspace_id}, 'initial_migration', NULL, {id}, 'file_export', 'full_history',
             DATE '2026-11-30', 'PHP', 'Asia/Manila', {config}, {config_hash},
             {key}, {correlation_id}, 'user', {user_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn set_batch_status(workspace_id: Uuid, batch_id: Uuid, status: &str) -> laravel::Result<()> {
    let next_status = status.to_string();
    db::transaction(async move |tx| {
        let previous_status: String = db::query!(
            tx,
            "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("migration batch missing"))?;
        let verification_report_id: Option<Uuid> = match next_status.as_str() {
            "ready_for_commit" => {
                db::query!(
                    tx,
                    "SELECT id FROM migration_verification_reports
                 WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
                   AND verification_type = 'pre_commit_validation' AND overall_result = 'passed'
                 ORDER BY created_at DESC, id DESC LIMIT 1"
                )
                .scalar()
                .await?
            }
            "verified" | "cutover_ready" => {
                let verification_type = if next_status == "verified" {
                    "post_commit_verification"
                } else {
                    "final_cutover_verification"
                };
                db::query!(
                    tx,
                    "SELECT id FROM migration_verification_reports
                     WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
                       AND verification_type = {verification_type}
                       AND overall_result IN ('passed', 'passed_with_remediation', 'documented_difference')
                     ORDER BY CASE overall_result
                         WHEN 'passed_with_remediation' THEN 0
                         WHEN 'passed' THEN 1
                         ELSE 2
                     END, created_at DESC, id DESC LIMIT 1"
                )
                .scalar()
                .await?
            }
            _ => None,
        };
        let event_id = str::uuid();
        let correlation_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type, previous_status, next_status,
                 batch_version, verification_report_id, actor_type, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, {next_status},
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}),
                 {verification_report_id}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE migration_batches
             SET status = {next_status}, version = version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {batch_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(())
}

async fn insert_verification_report(
    workspace_id: Uuid,
    batch_id: Uuid,
    verification_type: &str,
    overall_result: &str,
) -> laravel::Result<Uuid> {
    let input_snapshot = str::uuid();
    let report = str::uuid();
    let correlation_id = str::uuid();
    let snapshot_hash = sha(39);
    let report_hash = sha(40);
    let verification_type = verification_type.to_string();
    let overall_result = overall_result.to_string();
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_verification_input_snapshots (
                 id, workspace_id, batch_id, canonical_inputs_json, object_chain_heads_json,
                 mapping_decisions_json, effective_target_links_json, target_references_json,
                 verifier_version, rule_version, schema_version, canonical_snapshot_sha256,
                 actor_type, correlation_id
             ) VALUES (
                 {input_snapshot}, {workspace_id}, {batch_id}, '{{}}'::jsonb, '[]'::jsonb,
                 '[]'::jsonb, '[]'::jsonb, '[]'::jsonb,
                 'v1', 'v1', 'v1', {snapshot_hash}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_verification_reports (
                 id, workspace_id, batch_id, verification_type, verifier_version, rules_version,
                 started_at, finished_at, overall_result, critical_count, blocking_count,
                 summary_json, report_sha256, actor_type, correlation_id
             ) VALUES (
                 {report}, {workspace_id}, {batch_id}, {verification_type}, 'v1', 'v1',
                 now(), now(), {overall_result}, 0, 0,
                 '{{}}'::jsonb, {report_hash}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_verification_report_inputs (
                 id, workspace_id, verification_report_id, input_snapshot_id, position
             ) VALUES (gen_random_uuid(), {workspace_id}, {report}, {input_snapshot}, 1)"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    Ok(report)
}

async fn advance_batch_to_verifying(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    for status in ["normalizing", "mapping_review", "validating"] {
        set_batch_status(workspace_id, batch_id, status).await?;
    }
    insert_verification_report(workspace_id, batch_id, "pre_commit_validation", "passed").await?;
    for status in ["ready_for_commit", "committing", "committed", "verifying"] {
        set_batch_status(workspace_id, batch_id, status).await?;
    }
    Ok(())
}

async fn insert_source_artifact(workspace_id: Uuid, batch_id: Uuid, byte: u8) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let content_hash = sha(byte.wrapping_add(1));
    let payload_hash = sha(byte);
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_source_artifacts (
             id, workspace_id, batch_id, artifact_kind, content_sha256, payload_sha256,
             parser_version, encryption_state, redaction_state, retention_class, actor_type, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {batch_id}, 'json', {content_hash}, {payload_hash},
             'v1', 'plaintext_bounded', 'none', 'migration_evidence', 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn insert_operation(workspace_id: Uuid, batch_id: Uuid, key: &str, ordering: i32) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let correlation_id = str::uuid();
    let request_hash = sha(9);
    db::query!(
        "INSERT INTO migration_operations (
             id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
             request_sha256, correlation_id, actor_type
         ) VALUES ({id}, {workspace_id}, {batch_id}, {key}, 'normalize', {ordering}, {request_hash}, {correlation_id}, 'system')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn insert_identity(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    object_type: &str,
    key: &str,
) -> laravel::Result<Uuid> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO migration_object_identities (
             id, workspace_id, root_batch_id, introduced_batch_id, source_object_type,
             source_object_identity_key, identity_basis
         ) VALUES ({id}, {workspace_id}, {root_batch_id}, {root_batch_id}, {object_type}, {key}, 'stable_source_id')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn insert_object(
    workspace_id: Uuid,
    batch_id: Uuid,
    identity_id: Uuid,
    object_type: &str,
    version: i32,
    supersedes: Option<Uuid>,
) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let correlation_id = str::uuid();
    let payload = json!({"source": "test", "version": version});
    let payload_hash = sha(11);
    let dedupe_hash = sha(12);
    db::query!(
        "INSERT INTO migration_objects (
             id, workspace_id, batch_id, object_identity_id, object_version_number,
             supersedes_migration_object_id, presence_state, source_object_type, source_object_id,
             canonical_payload_json, payload_sha256, parse_status, normalization_status,
             object_dedupe_sha256, actor_type, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {batch_id}, {identity_id}, {version}, {supersedes}, 'present', {object_type}, 'qb-1',
             {payload}, {payload_hash}, 'parsed', 'normalized', {dedupe_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn cash_account(workspace_id: Uuid) -> laravel::Result<Uuid> {
    db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing cash account"))
}

async fn create_new_mapping_evidence(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    identity_id: Uuid,
) -> laravel::Result<(Uuid, String, String)> {
    let identity_text = identity_id.to_string();
    let existing_mapping: Option<Uuid> = db::query!(
        "SELECT current_mapping_id FROM migration_mapping_states
         WHERE workspace_id = {workspace_id} AND root_batch_id = {root_batch_id}
           AND subject_type = 'account' AND subject_key = {identity_text}"
    )
    .scalar()
    .await?;

    let dependency_hash;
    if existing_mapping.is_none() {
        let owner_id: i64 = db::query!("SELECT created_by FROM workspaces WHERE id = {workspace_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("workspace creator missing"))?;
        let dependency = json!({"name": "Created target", "type": "Bank"});
        dependency_hash = dependency_input_sha256(&dependency);
        let mapping_id = str::uuid();
        let correlation_id = str::uuid();
        db::query!(
            "INSERT INTO migration_mappings (
                 id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
                 subject_object_identity_id, dependency_input_json, dependency_input_sha256,
                 proposed_target_type, decision_action, status, mapping_version, actor_type, correlation_id
             ) VALUES (
                 {mapping_id}, {workspace_id}, {root_batch_id}, {root_batch_id}, 'account', {identity_text}, {identity_id},
                 {dependency}, {dependency_hash}, 'account', 'create_new', 'approved', 1, 'user', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "INSERT INTO migration_mapping_states (
                 id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
                 status, current_dependency_input_sha256, actor_type, correlation_id
             ) VALUES (
                 gen_random_uuid(), {workspace_id}, {root_batch_id}, 'account', {identity_text}, {mapping_id},
                 'approved', {dependency_hash}, 'user', {correlation_id}
             )"
        )
        .insert()
        .await?;
        let decision_id = str::uuid();
        let decision_hash = sha(41);
        db::query!(
            "INSERT INTO migration_mapping_decisions (
                 id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
                 decision_type, target_diff_json, actor_capability, signed_off_by, signed_off_at, correlation_id
             ) VALUES (
                 {decision_id}, {workspace_id}, {mapping_id}, 1, {decision_hash}, {dependency_hash},
                 'create_new', '{{}}'::jsonb, 'owner', {owner_id}, now(), {correlation_id}
             )"
        )
        .insert()
        .await?;
    }

    let decision_id: Uuid = db::query!(
        "SELECT md.id
         FROM migration_mapping_states state
         JOIN migration_mapping_decisions md
           ON md.workspace_id = state.workspace_id AND md.mapping_id = state.current_mapping_id
         WHERE state.workspace_id = {workspace_id} AND state.root_batch_id = {root_batch_id}
           AND state.subject_type = 'account' AND state.subject_key = {identity_text}
           AND md.decision_type = 'create_new'"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("create-new mapping evidence missing"))?;
    let decision_hash: String = db::query!(
        "SELECT md.decision_sha256
         FROM migration_mapping_states state
         JOIN migration_mapping_decisions md
           ON md.workspace_id = state.workspace_id AND md.mapping_id = state.current_mapping_id
         WHERE state.workspace_id = {workspace_id} AND state.root_batch_id = {root_batch_id}
           AND state.subject_type = 'account' AND state.subject_key = {identity_text}
           AND md.decision_type = 'create_new'"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("create-new decision hash missing"))?;
    let dependency_hash: String = db::query!(
        "SELECT state.current_dependency_input_sha256
         FROM migration_mapping_states state
         WHERE state.workspace_id = {workspace_id} AND state.root_batch_id = {root_batch_id}
           AND state.subject_type = 'account' AND state.subject_key = {identity_text}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("create-new dependency hash missing"))?;
    Ok((decision_id, decision_hash, dependency_hash))
}

async fn insert_reuse_mapping_evidence(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    identity_id: Uuid,
    account_id: Uuid,
    signer_user_id: i64,
    actor_capability: &str,
) -> laravel::Result<(Uuid, String, String)> {
    let identity_text = identity_id.to_string();
    let dependency = json!({"name": "Reused target", "type": "Bank"});
    let dependency_hash = dependency_input_sha256(&dependency);
    let correlation_id = str::uuid();
    let mapping_id = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             proposed_target_type, decision_action, status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {mapping_id}, {workspace_id}, {root_batch_id}, {root_batch_id}, 'account', {identity_text}, {identity_id},
             {dependency}, {dependency_hash}, 'account', 'reuse_existing', 'approved', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
             status, current_dependency_input_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {workspace_id}, {root_batch_id}, 'account', {identity_text}, {mapping_id},
             'approved', {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let decision_id = str::uuid();
    let decision_hash = sha(42);
    db::query!(
        "INSERT INTO migration_mapping_decisions (
             id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
             decision_type, decision_target_type, decision_target_id, target_diff_json,
             actor_capability, signed_off_by, signed_off_at, correlation_id
         ) VALUES (
             {decision_id}, {workspace_id}, {mapping_id}, 1, {decision_hash}, {dependency_hash},
             'reuse_existing', 'account', {account_id}, '{{}}'::jsonb, {actor_capability}, {signer_user_id}, now(), {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok((decision_id, decision_hash, dependency_hash))
}

struct OwnershipLinkInput {
    workspace_id: Uuid,
    root_batch_id: Uuid,
    identity_id: Uuid,
    object_id: Uuid,
    account_id: Uuid,
}

async fn insert_account_ownership_link(
    input: OwnershipLinkInput,
    version: i32,
    supersedes: Option<Uuid>,
    assertion_state: &str,
) -> laravel::Result<Uuid> {
    let OwnershipLinkInput {
        workspace_id,
        root_batch_id,
        identity_id,
        object_id,
        account_id,
    } = input;
    let id = str::uuid();
    let correlation_id = str::uuid();
    let (
        approved_mapping_decision_id,
        approved_mapping_version,
        approved_mapping_sha256,
        approved_mapping_dependency_sha256,
    ) = if assertion_state == "linked" {
        let (decision_id, decision_hash, dependency_hash) =
            create_new_mapping_evidence(workspace_id, root_batch_id, identity_id).await?;
        (Some(decision_id), Some(1), Some(decision_hash), Some(dependency_hash))
    } else {
        (None, None, None, None)
    };
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {identity_id}, {object_id}, 'ownership', 'account', 'primary',
             {version}, {supersedes}, {account_id}, 'created', {assertion_state},
             {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
             {approved_mapping_dependency_sha256}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

#[laravel::test]
async fn migration_batch_operations_preserve_lineage_idempotency_and_immutable_requests(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-batch").await?;
    let root = insert_initial_batch(ws, user, "batch-root").await?;

    let duplicate = insert_initial_batch(ws, user, "batch-root").await;
    assert!(
        duplicate.is_err(),
        "batch idempotency keys must be unique per workspace"
    );

    let replacement_sha = sha(99);
    let immutable_update = db::query!(
        "UPDATE migration_batches SET batch_config_sha256 = {replacement_sha} WHERE workspace_id = {ws} AND id = {root}"
    )
    .statement()
    .await;
    assert!(immutable_update.is_err(), "batch config evidence must be immutable");

    let child = insert_batch(ws, user, "delta_refresh", Some(root), root, "batch-child").await?;
    let operation = insert_operation(ws, child, "normalize", 0).await?;
    let duplicate_key = insert_operation(ws, child, "normalize", 1).await;
    assert!(duplicate_key.is_err(), "operation keys must be unique within a batch");

    let replacement_sha = sha(98);
    let request_update = db::query!(
        "UPDATE migration_operations SET request_sha256 = {replacement_sha} WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await;
    assert!(request_update.is_err(), "operation request hash must be immutable");

    let dependent = insert_operation(ws, child, "apply-reference", 1).await?;
    db::query!(
        "INSERT INTO migration_operation_dependencies (id, workspace_id, batch_id, operation_id, depends_on_operation_id)
         VALUES (gen_random_uuid(), {ws}, {child}, {dependent}, {operation})"
    )
    .insert()
    .await?;
    let premature = db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = attempt_count + 1, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {dependent}"
    )
    .statement()
    .await;
    assert!(
        premature.is_err(),
        "dependent operations cannot run before their dependencies succeed"
    );

    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let missing_operation_event = db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = attempt_count + 1, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await;
    assert!(
        missing_operation_event.is_err(),
        "operation transitions require exact append-only event evidence"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let operation_event_correlation = str::uuid();
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type,
             previous_status, next_status, previous_attempt_count, next_attempt_count, operation_version,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {child}, {operation}, 'status_transition',
             'pending', 'running', 0, 1, 2, 'system', {operation_event_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = attempt_count + 1, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await?;
    let missing_result = db::query!(
        "UPDATE migration_operations
         SET status = 'succeeded', version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await;
    assert!(
        missing_result.is_err(),
        "successful operations require immutable result evidence hashes"
    );
    let result_hash = sha(10);
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type,
             previous_status, next_status, previous_attempt_count, next_attempt_count,
             result_sha256, operation_version, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {child}, {operation}, 'status_transition',
             'running', 'succeeded', 1, 1, {result_hash}, 3, 'system', {operation_event_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_operations
         SET status = 'succeeded', result_sha256 = {result_hash}, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await?;
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type,
             previous_status, next_status, previous_attempt_count, next_attempt_count, operation_version,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {child}, {dependent}, 'status_transition',
             'pending', 'running', 0, 1, 2, 'system', {operation_event_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = attempt_count + 1, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {dependent}"
    )
    .statement()
    .await?;
    let rerun_terminal = db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = attempt_count + 1, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await;
    assert!(
        rerun_terminal.is_err(),
        "terminal operation states cannot re-enter running"
    );

    let journals: i64 = db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .unwrap_or(0);
    let journal_lines: i64 = db::query!("SELECT COUNT(*)::bigint FROM journal_lines WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .unwrap_or(0);
    let reconciliations: i64 = db::query!("SELECT COUNT(*)::bigint FROM reconciliations WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .unwrap_or(0);
    let statement_lines: i64 = db::query!("SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(
        (journals, journal_lines, reconciliations, statement_lines),
        (0, 0, 0, 0),
        "control-plane schema must not write ledger or reconciliation rows"
    );
    Ok(())
}

#[laravel::test]
async fn terminal_supersession_requires_same_operation_scope_and_window(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-terminal-scope").await?;
    let root = insert_initial_batch(ws, user, "terminal-scope-root").await?;
    let verified_replacement = str::uuid();
    let failed_mismatch = str::uuid();
    let failed_scope_mismatch = str::uuid();
    let failed_match = str::uuid();
    let correlation_id = str::uuid();
    let config = json!({"scope": "terminal-scope-test"});
    let config_hash = sha(7);

    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {verified_replacement}, {ws}, 'delta_refresh', {root}, {root}, 'file_export', 'full_history',
             DATE '2026-12-31', 'bank_sync_window', 'bank-transactions', DATE '2026-12-01', DATE '2026-12-31',
             'PHP', 'Asia/Manila', 'verified', {config}, {config_hash},
             'terminal-scope-replacement', {correlation_id}, 'user', {user}
         )"
    )
    .insert()
    .await?;

    let mismatched = db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, terminal_chain_effect, superseded_by_batch_id,
             actor_type, actor_user_id
         ) VALUES (
             {failed_mismatch}, {ws}, 'delta_refresh', {root}, {root}, 'file_export', 'full_history',
             DATE '2026-11-30', 'bank_sync_window', 'bank-transactions', DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 'Asia/Manila', 'failed', {config}, {config_hash},
             'terminal-scope-mismatch', {correlation_id}, 'superseded', {verified_replacement},
             'user', {user}
         )"
    )
    .insert()
    .await;
    assert!(
        mismatched.is_err(),
        "terminal supersession must reject a different operation window"
    );

    let scope_mismatched = db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, terminal_chain_effect, superseded_by_batch_id,
             actor_type, actor_user_id
         ) VALUES (
             {failed_scope_mismatch}, {ws}, 'delta_refresh', {root}, {root}, 'file_export', 'full_history',
             DATE '2026-12-31', 'bank_sync_window', 'journal-entries', DATE '2026-12-01', DATE '2026-12-31',
             'PHP', 'Asia/Manila', 'failed', {config}, {config_hash},
             'terminal-scope-key-mismatch', {correlation_id}, 'superseded', {verified_replacement},
             'user', {user}
         )"
    )
    .insert()
    .await;
    assert!(
        scope_mismatched.is_err(),
        "terminal supersession must reject a different typed operation scope key"
    );

    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, terminal_chain_effect, superseded_by_batch_id,
             actor_type, actor_user_id
         ) VALUES (
             {failed_match}, {ws}, 'delta_refresh', {root}, {root}, 'file_export', 'full_history',
             DATE '2026-12-31', 'bank_sync_window', 'bank-transactions', DATE '2026-12-01', DATE '2026-12-31',
             'PHP', 'Asia/Manila', 'failed', {config}, {config_hash},
             'terminal-scope-match', {correlation_id}, 'superseded', {verified_replacement},
             'user', {user}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

#[laravel::test]
async fn migration_object_versions_are_exactly_one_linear_chain(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-objects").await?;
    let root = insert_initial_batch(ws, user, "object-root").await?;
    let identity = insert_identity(ws, root, "account", "qb-account-1").await?;

    let v1 = insert_object(ws, root, identity, "account", 1, None).await?;
    let skipped = insert_object(ws, root, identity, "account", 3, Some(v1)).await;
    assert!(skipped.is_err(), "object lineage must reject skipped versions");

    let wrong_parent = insert_object(ws, root, identity, "account", 2, None).await;
    assert!(
        wrong_parent.is_err(),
        "non-first object versions require their immediate parent"
    );

    let v2 = insert_object(ws, root, identity, "account", 2, Some(v1)).await?;
    let branch = insert_object(ws, root, identity, "account", 2, Some(v1)).await;
    assert!(
        branch.is_err(),
        "object lineage must reject duplicate versions and branches"
    );

    let replacement_sha = sha(97);
    let immutable = db::query!(
        "UPDATE migration_objects SET payload_sha256 = {replacement_sha} WHERE workspace_id = {ws} AND id = {v2}"
    )
    .statement()
    .await;
    assert!(immutable.is_err(), "object versions must be immutable");
    Ok(())
}

#[laravel::test]
async fn target_links_enforce_typed_targets_ownership_exclusivity_and_usage_many_to_one(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-links").await?;
    let root = insert_initial_batch(ws, user, "link-root").await?;
    let account = cash_account(ws).await?;
    let identity_a = insert_identity(ws, root, "account", "qb-account-a").await?;
    let identity_b = insert_identity(ws, root, "account", "qb-account-b").await?;
    let object_a = insert_object(ws, root, identity_a, "account", 1, None).await?;
    let object_b = insert_object(ws, root, identity_b, "account", 1, None).await?;

    let first = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_a,
            object_id: object_a,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await?;
    let conflicting = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_b,
            object_id: object_b,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await;
    assert!(conflicting.is_err(), "exclusive ownership links cannot share a target");

    let usage_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             {usage_id}, {ws}, {identity_b}, {object_b}, 'usage', 'account', 'account_usage',
             1, {account}, 'referenced', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let invalid_usage_action = str::uuid();
    let invalid = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             {invalid_usage_action}, {ws}, {identity_b}, {object_b}, 'usage', 'account', 'bad_usage',
             1, {account}, 'created', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(invalid.is_err(), "usage links must use referenced actions");

    let retracted = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_a,
            object_id: object_a,
            account_id: account,
        },
        2,
        Some(first),
        "retracted_error",
    )
    .await?;
    assert_ne!(retracted, first);
    let after_retraction = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_b,
            object_id: object_b,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await;
    assert!(
        after_retraction.is_ok(),
        "retracted ownership must free the target for correction"
    );

    let unapproved_created = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity_b}, {object_b}, 'ownership', 'account', 'created-without-evidence',
             1, {account}, 'created', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        unapproved_created.is_err(),
        "created ownership links require approved create-new mapping evidence"
    );

    let object_b_v2 = insert_object(ws, root, identity_b, "account", 2, Some(object_b)).await?;
    let stale_object_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity_b}, {object_b}, 'usage', 'account', 'stale-object-usage',
             1, {account}, 'referenced', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        stale_object_link.is_err(),
        "superseded object versions cannot assert new target links"
    );
    assert_ne!(object_b_v2, object_b);
    Ok(())
}

#[laravel::test]
async fn mapping_versions_decisions_and_states_enforce_exact_dependency_evidence(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-mappings").await?;
    let root = insert_initial_batch(ws, user, "mapping-root").await?;
    let identity = insert_identity(ws, root, "account", "qb-map-account").await?;
    let dependency = json!({"name": "Cash", "type": "Bank"});
    let dependency_hash = dependency_input_sha256(&dependency);
    let account = cash_account(ws).await?;

    let mapping = str::uuid();
    let identity_text = identity.to_string();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             proposed_target_type, decision_action, status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {mapping}, {ws}, {root}, {root}, 'account', {identity_text}, {identity}, {dependency}, {dependency_hash},
             'account', 'reuse_existing', 'approved', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let state = str::uuid();
    db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
             status, current_dependency_input_sha256, actor_type, correlation_id
         ) VALUES ({state}, {ws}, {root}, 'account', {identity_text}, {mapping}, 'approved', {dependency_hash}, 'user', {correlation_id})"
    )
    .insert()
    .await?;

    let decision = str::uuid();
    let decision_hash = sha(30);
    db::query!(
        "INSERT INTO migration_mapping_decisions (
             id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
             decision_type, decision_target_type, decision_target_id, target_diff_json,
             actor_capability, signed_off_by, signed_off_at, correlation_id
         ) VALUES (
             {decision}, {ws}, {mapping}, 1, {decision_hash}, {dependency_hash},
             'reuse_existing', 'account', {account}, '{{\"target\":\"cash\"}}'::jsonb, 'owner', {user}, now(), {correlation_id}
         )"
    )
    .insert()
    .await?;

    let wrong_hash = sha(31);
    let wrong_dependency = db::query!(
        "INSERT INTO migration_mapping_decisions (
             id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
             decision_type, target_diff_json, actor_capability, signed_off_by, signed_off_at, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {mapping}, 1, {wrong_hash}, {wrong_hash},
             'quarantine', '{{}}'::jsonb, 'owner', {user}, now(), {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        wrong_dependency.is_err(),
        "decisions must match exact dependency input hash"
    );

    let decisionless_identity = insert_identity(ws, root, "account", "qb-decisionless-account").await?;
    let decisionless_identity_text = decisionless_identity.to_string();
    let decisionless_mapping = str::uuid();
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let decisionless = db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {decisionless_mapping}, {ws}, {root}, {root}, 'account', {decisionless_identity_text}, {decisionless_identity},
             {dependency}, {dependency_hash}, 'approved', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        decisionless.is_err(),
        "approved mapping versions require exact immutable decision evidence"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let unapproved_identity = insert_identity(ws, root, "account", "qb-unapproved-account").await?;
    let unapproved_identity_text = unapproved_identity.to_string();
    let unapproved_mapping = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {unapproved_mapping}, {ws}, {root}, {root}, 'account', {unapproved_identity_text}, {unapproved_identity},
             {dependency}, {dependency_hash}, 'proposed', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let unapproved_state = db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
             status, current_dependency_input_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, 'account', {unapproved_identity_text}, {unapproved_mapping},
             'approved', {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        unapproved_state.is_err(),
        "approved mapping states require exact immutable decision evidence"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let object = insert_object(ws, root, identity, "account", 1, None).await?;
    let reuse_link = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             {reuse_link}, {ws}, {identity}, {object}, 'ownership', 'account', 'primary',
             1, {account}, 'reused_existing', 'linked',
             {decision}, 1, {decision_hash}, {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let conflict_identity = insert_identity(ws, root, "account", "qb-created-conflict-account").await?;
    let conflict_object = insert_object(ws, root, conflict_identity, "account", 1, None).await?;
    let created_over_reused = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: conflict_identity,
            object_id: conflict_object,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await;
    assert!(
        created_over_reused.is_err(),
        "created ownership cannot ignore an active reused-existing ownership claim"
    );

    let wrong_identity = insert_identity(ws, root, "account", "qb-other-account").await?;
    let wrong_object = insert_object(ws, root, wrong_identity, "account", 1, None).await?;
    let wrong_subject_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {wrong_identity}, {wrong_object}, 'ownership', 'account', 'primary',
             1, {account}, 'reused_existing', 'linked',
             {decision}, 1, {decision_hash}, {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        wrong_subject_link.is_err(),
        "mapping evidence cannot authorize a different source object identity"
    );

    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let stale_head = db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             proposed_target_type, decision_action, status, mapping_version, supersedes_mapping_id,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, {root}, 'account', {identity_text}, {identity}, {dependency}, {dependency_hash},
             'account', 'reuse_existing', 'approved', 2, {mapping}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        stale_head.is_err(),
        "new mapping versions must advance the mutable mapping state head by commit"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let changed_dependency = json!({"name": "Cash renamed", "type": "Bank"});
    let changed_hash = dependency_input_sha256(&changed_dependency);
    let mapping_v2 = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             status, mapping_version, supersedes_mapping_id, actor_type, correlation_id
         ) VALUES (
             {mapping_v2}, {ws}, {root}, {root}, 'account', {identity_text}, {identity},
             {changed_dependency}, {changed_hash}, 'stale_requires_reapproval', 2, {mapping}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_mapping_states
         SET current_mapping_id = {mapping_v2}, status = 'stale_requires_reapproval',
             current_dependency_input_sha256 = {changed_hash}, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND root_batch_id = {root} AND subject_type = 'account' AND subject_key = {identity_text}"
    )
    .statement()
    .await?;
    let stale_decision_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object}, 'ownership', 'account', 'stale-decision-secondary',
             1, {account}, 'reused_existing', 'linked',
             {decision}, 1, {decision_hash}, {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        stale_decision_link.is_err(),
        "superseded or stale mapping evidence cannot authorize new target links"
    );

    let wrong_hash = sha(32);
    let immutable = db::query!(
        "UPDATE migration_mappings SET dependency_input_sha256 = {wrong_hash} WHERE workspace_id = {ws} AND id = {mapping}"
    )
    .statement()
    .await;
    assert!(immutable.is_err(), "mapping versions must be immutable");
    Ok(())
}

async fn fail_batch_as_non_authoritative(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    db::transaction(async move |tx| {
        let previous_status: String = db::query!(
            tx,
            "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("migration batch missing"))?;
        let event_id = str::uuid();
        let correlation_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type, previous_status, next_status,
                 batch_version, actor_type, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, 'failed',
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}),
                 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        let classification_event_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type,
                 previous_terminal_chain_effect, next_terminal_chain_effect,
                 batch_version, actor_type, correlation_id
             ) VALUES (
                 {classification_event_id}, {workspace_id}, {batch_id}, 'terminal_chain_effect_classified',
                 NULL, 'non_authoritative',
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}),
                 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE migration_batches
             SET status = 'failed', terminal_chain_effect = 'non_authoritative', version = version + 1
             WHERE workspace_id = {workspace_id} AND id = {batch_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(())
}

async fn activate_shadow_candidate(workspace_id: Uuid, state_id: Uuid, candidate: Uuid) -> laravel::Result<()> {
    db::transaction(async move |tx| {
        let previous_authoritative_system: String = db::query!(
            tx,
            "SELECT current_authoritative_system FROM workspace_migration_states WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
        let previous_interaction_mode: String = db::query!(
            tx,
            "SELECT migration_interaction_mode FROM workspace_migration_states WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
        let previous_write_policy: Option<String> = db::query!(
            tx,
            "SELECT parallel_run_write_policy FROM workspace_migration_states WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
        let previous_epoch: i64 = db::query!(
            tx,
            "SELECT comparison_epoch FROM workspace_migration_states WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
        let previous_candidate: Option<Uuid> = db::query!(
            tx,
            "SELECT active_cutover_candidate_batch_id FROM workspace_migration_states WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("workspace migration state missing"))?;
        let next_epoch = previous_epoch + 1;
        let event_id = str::uuid();
        let correlation_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO workspace_migration_state_events (
                 id, workspace_id, workspace_migration_state_id, event_type,
                 previous_authoritative_system, next_authoritative_system,
                 previous_interaction_mode, next_interaction_mode,
                 previous_write_policy, next_write_policy, comparison_epoch,
                 previous_cutover_candidate_batch_id, next_cutover_candidate_batch_id, actor_type, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {state_id}, 'authority_transition',
                 {previous_authoritative_system}, 'quickbooks_online',
                 {previous_interaction_mode}, 'quickbooks_authoritative_shadow',
                 {previous_write_policy}, 'hard_read_only', {next_epoch},
                 {previous_candidate}, {candidate}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE workspace_migration_states
             SET current_authoritative_system = 'quickbooks_online',
                 migration_interaction_mode = 'quickbooks_authoritative_shadow',
                 parallel_run_write_policy = 'hard_read_only',
                 comparison_epoch = {next_epoch},
                 active_cutover_candidate_batch_id = {candidate},
                 version = version + 1
             WHERE workspace_id = {workspace_id} AND id = {state_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn verification_reports_acceptances_and_candidate_chain_validity_are_exact(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-verification").await?;
    let root = insert_initial_batch(ws, user, "verify-root").await?;
    advance_batch_to_verifying(ws, root).await?;

    let state_id: Uuid = db::query!("SELECT id FROM workspace_migration_states WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .expect("workspace migration state initialized with workspace");
    let correlation_id = str::uuid();
    let invalid_state = activate_shadow_candidate(ws, state_id, root).await;
    assert!(
        invalid_state.is_err(),
        "candidate requires acceptable post-commit verification"
    );

    let input_snapshot = str::uuid();
    let snapshot_hash = sha(39);
    db::query!(
        "INSERT INTO migration_verification_input_snapshots (
             id, workspace_id, batch_id, canonical_inputs_json, object_chain_heads_json,
             mapping_decisions_json, effective_target_links_json, target_references_json,
             verifier_version, rule_version, schema_version, canonical_snapshot_sha256,
             actor_type, correlation_id
         ) VALUES (
             {input_snapshot}, {ws}, {root}, '{{}}'::jsonb, '[]'::jsonb,
             '[]'::jsonb, '[]'::jsonb, '[]'::jsonb,
             'v1', 'v1', 'v1', {snapshot_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let report = str::uuid();
    let report_hash = sha(40);
    let report_hash_for_insert = report_hash.clone();
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_verification_reports (
                 id, workspace_id, batch_id, verification_type, verifier_version, rules_version,
                 started_at, finished_at, overall_result, critical_count, blocking_count,
                 summary_json, report_sha256, actor_type, correlation_id
             ) VALUES (
                 {report}, {ws}, {root}, 'post_commit_verification', 'v1', 'v1',
                 now(), now(), 'documented_difference', 0, 1,
                 '{{\"difference\":\"tax rounding\"}}'::jsonb, {report_hash_for_insert}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_verification_report_inputs (
                 id, workspace_id, verification_report_id, input_snapshot_id, position
             ) VALUES (gen_random_uuid(), {ws}, {report}, {input_snapshot}, 1)"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let other_batch = insert_initial_batch(ws, user, "verify-other-root").await?;
    let wrong_batch_input = str::uuid();
    db::query!(
        "INSERT INTO migration_verification_input_snapshots (
             id, workspace_id, batch_id, canonical_inputs_json, object_chain_heads_json,
             mapping_decisions_json, effective_target_links_json, target_references_json,
             verifier_version, rule_version, schema_version, canonical_snapshot_sha256,
             actor_type, correlation_id
         ) VALUES (
             {wrong_batch_input}, {ws}, {other_batch}, '{{}}'::jsonb, '[]'::jsonb,
             '[]'::jsonb, '[]'::jsonb, '[]'::jsonb,
             'v1', 'v1', 'v1', {snapshot_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let cross_batch_input = db::query!(
        "INSERT INTO migration_verification_report_inputs (
             id, workspace_id, verification_report_id, input_snapshot_id, position
         ) VALUES (gen_random_uuid(), {ws}, {report}, {wrong_batch_input}, 2)"
    )
    .insert()
    .await;
    assert!(
        cross_batch_input.is_err(),
        "verification report inputs must belong to the report batch"
    );

    let wrong_hash = sha(41);
    let bad_acceptance = db::query!(
        "INSERT INTO migration_verification_acceptances (
             id, workspace_id, verification_report_id, report_sha256, acceptance_scope_json,
             reason, signer_user_id, signer_capability, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {report}, {wrong_hash}, '{{\"scope\":\"all\"}}'::jsonb,
             'accepted rounding difference', {user}, 'owner', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(bad_acceptance.is_err(), "acceptance must reference exact report hash");

    db::query!(
        "INSERT INTO migration_verification_acceptances (
             id, workspace_id, verification_report_id, report_sha256, acceptance_scope_json,
             reason, signer_user_id, signer_capability, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {report}, {report_hash}, '{{\"scope\":\"all\"}}'::jsonb,
             'accepted rounding difference', {user}, 'owner', {correlation_id}
         )"
    )
    .insert()
    .await?;

    set_batch_status(ws, root, "verified").await?;

    activate_shadow_candidate(ws, state_id, root).await?;

    let failed_child = insert_batch(ws, user, "delta_refresh", Some(root), root, "failed-child").await?;
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let unclassified_failure = set_batch_status(ws, failed_child, "failed").await;
    assert!(
        unclassified_failure.is_err(),
        "unresolved failed child batches must invalidate an active candidate by commit"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    fail_batch_as_non_authoritative(ws, failed_child).await?;
    db::query!(
        "UPDATE workspace_migration_states SET version = version + 1 WHERE workspace_id = {ws} AND id = {state_id}"
    )
    .statement()
    .await?;
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_mapping_and_object_head_boundaries_now_fail_closed(app: Application) -> laravel::Result<()> {
    let _ = app;

    let forward = json!({"name":"Cash","type":"Bank"});
    let reverse = json!({"type":"Bank","name":"Cash"});
    assert_eq!(
        dependency_input_sha256(&forward),
        dependency_input_sha256(&reverse),
        "canonical dependency hashes must ignore object insertion order"
    );

    let (ws, user) = setup_workspace("migration-reviewer-probe-inversion").await?;
    let root = insert_initial_batch(ws, user, "probe-inversion-root").await?;
    let identity = insert_identity(ws, root, "account", "qb-probe-account").await?;
    let object_v1 = insert_object(ws, root, identity, "account", 1, None).await?;
    let account = cash_account(ws).await?;
    let dependency = json!({"name":"Cash","type":"Bank"});
    let dependency_hash = dependency_input_sha256(&dependency);
    let identity_text = identity.to_string();
    let correlation_id = str::uuid();
    let mapping_v1 = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             proposed_target_type, decision_action, status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {mapping_v1}, {ws}, {root}, {root}, 'account', {identity_text}, {identity}, {dependency}, {dependency_hash},
             'account', 'reuse_existing', 'approved', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
             status, current_dependency_input_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, 'account', {identity_text}, {mapping_v1},
             'approved', {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let decision_v1 = str::uuid();
    let decision_hash = sha(30);
    db::query!(
        "INSERT INTO migration_mapping_decisions (
             id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
             decision_type, decision_target_type, decision_target_id, target_diff_json,
             actor_capability, signed_off_by, signed_off_at, correlation_id
         ) VALUES (
             {decision_v1}, {ws}, {mapping_v1}, 1, {decision_hash}, {dependency_hash},
             'reuse_existing', 'account', {account}, '{{}}'::jsonb, 'owner', {user}, now(), {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object_v1}, 'ownership', 'account', 'primary',
             1, {account}, 'reused_existing', 'linked',
             {decision_v1}, 1, {decision_hash}, {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let changed_dependency = json!({"name":"Cash renamed","type":"Bank"});
    let changed_hash = dependency_input_sha256(&changed_dependency);
    let mapping_v2 = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             status, mapping_version, supersedes_mapping_id, actor_type, correlation_id
         ) VALUES (
             {mapping_v2}, {ws}, {root}, {root}, 'account', {identity_text}, {identity}, {changed_dependency}, {changed_hash},
             'stale_requires_reapproval', 2, {mapping_v1}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_mapping_states
         SET current_mapping_id = {mapping_v2}, status = 'stale_requires_reapproval',
             current_dependency_input_sha256 = {changed_hash}, version = version + 1, updated_at = now()
         WHERE workspace_id = {ws} AND root_batch_id = {root} AND subject_type = 'account' AND subject_key = {identity_text}"
    )
    .statement()
    .await?;
    let stale_decision_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object_v1}, 'ownership', 'account', 'secondary',
             1, {account}, 'reused_existing', 'linked',
             {decision_v1}, 1, {decision_hash}, {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        stale_decision_link.is_err(),
        "superseded/stale mapping evidence must not authorize a new target link"
    );

    let object_v2 = insert_object(ws, root, identity, "account", 2, Some(object_v1)).await?;
    let stale_object_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object_v1}, 'usage', 'account', 'stale-object-usage',
             1, {account}, 'referenced', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        stale_object_link.is_err(),
        "superseded object versions must not assert new target links"
    );

    let unapproved_created_link = db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object_v2}, 'ownership', 'account', 'created-without-evidence',
             1, {account}, 'created', 'linked', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        unapproved_created_link.is_err(),
        "created ownership links must require approved create-new mapping evidence"
    );

    let identity_b = insert_identity(ws, root, "account", "qb-probe-account-b").await?;
    let object_b = insert_object(ws, root, identity_b, "account", 1, None).await?;
    let created_over_reused = insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_b,
            object_id: object_b,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await;
    assert!(
        created_over_reused.is_err(),
        "created ownership must respect active reused-existing ownership claims"
    );
    Ok(())
}

#[laravel::test]
async fn reviewer_round2_reused_collision_and_human_signoff_boundaries(app: Application) -> laravel::Result<()> {
    let _ = app;

    let (ws, user) = setup_workspace("migration-round2-probe-inversion").await?;
    let root = insert_initial_batch(ws, user, "round2-probe-root").await?;
    let identity_a = insert_identity(ws, root, "account", "qb-round2-account-a").await?;
    let identity_b = insert_identity(ws, root, "account", "qb-round2-account-b").await?;
    let object_a = insert_object(ws, root, identity_a, "account", 1, None).await?;
    let object_b = insert_object(ws, root, identity_b, "account", 1, None).await?;
    let account = cash_account(ws).await?;

    insert_account_ownership_link(
        OwnershipLinkInput {
            workspace_id: ws,
            root_batch_id: root,
            identity_id: identity_a,
            object_id: object_a,
            account_id: account,
        },
        1,
        None,
        "linked",
    )
    .await?;
    let (reuse_decision, reuse_decision_hash, reuse_dependency_hash) =
        insert_reuse_mapping_evidence(ws, root, identity_b, account, user, "owner").await?;
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity_b}, {object_b}, 'ownership', 'account', 'primary',
             1, {account}, 'reused_existing', 'linked',
             {reuse_decision}, 1, {reuse_decision_hash}, {reuse_dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let viewer_email = "migration-round2-viewer@example.test";
    let viewer_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Migration Viewer', {viewer_email}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("viewer user id");
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES (gen_random_uuid(), {ws}, {viewer_id}, 'viewer')"
    )
    .insert()
    .await?;

    let identity_c = insert_identity(ws, root, "account", "qb-round2-account-c").await?;
    let identity_c_text = identity_c.to_string();
    let other_account: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {ws} AND account_number = '10200'")
            .scalar()
            .await?
            .expect("second bank account");
    let dependency = json!({"name": "System viewer target", "type": "Bank"});
    let dependency_hash = dependency_input_sha256(&dependency);
    let mapping_id = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, dependency_input_json, dependency_input_sha256,
             proposed_target_type, decision_action, status, mapping_version, actor_type, correlation_id
         ) VALUES (
             {mapping_id}, {ws}, {root}, {root}, 'account', {identity_c_text}, {identity_c},
             {dependency}, {dependency_hash}, 'account', 'reuse_existing', 'approved', 1, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id,
             status, current_dependency_input_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, 'account', {identity_c_text}, {mapping_id},
             'approved', {dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let system_capability = "system";
    let system_viewer_decision = db::query!(
        "INSERT INTO migration_mapping_decisions (
             id, workspace_id, mapping_id, mapping_version, decision_sha256, dependency_input_sha256,
             decision_type, decision_target_type, decision_target_id, target_diff_json,
             actor_capability, signed_off_by, signed_off_at, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {mapping_id}, 1, {reuse_decision_hash}, {dependency_hash},
             'reuse_existing', 'account', {other_account}, '{{}}'::jsonb,
             {system_capability}, {viewer_id}, now(), {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        system_viewer_decision.is_err(),
        "system-capability reuse approval signed by a viewer must fail closed"
    );

    let admin_email = "migration-round2-admin@example.test";
    let admin_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Migration Admin', {admin_email}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("admin user id");
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES (gen_random_uuid(), {ws}, {admin_id}, 'admin')"
    )
    .insert()
    .await?;
    let identity_d = insert_identity(ws, root, "account", "qb-round2-account-d").await?;
    let object_d = insert_object(ws, root, identity_d, "account", 1, None).await?;
    let (admin_decision, admin_decision_hash, admin_dependency_hash) =
        insert_reuse_mapping_evidence(ws, root, identity_d, other_account, admin_id, "admin").await?;
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, account_id, action, assertion_state,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity_d}, {object_d}, 'ownership', 'account', 'primary',
             1, {other_account}, 'reused_existing', 'linked',
             {admin_decision}, 1, {admin_decision_hash}, {admin_dependency_hash}, 'user', {correlation_id}
         )"
    )
    .insert()
    .await?;

    Ok(())
}

#[laravel::test]
async fn migration_tables_enforce_force_rls_for_control_plane_rows(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (ws_a, user_a) = setup_workspace("migration-rls-a").await?;
    let (ws_b, user_b) = setup_workspace("migration-rls-b").await?;
    insert_initial_batch(ws_a, user_a, "rls-a").await?;
    insert_initial_batch(ws_b, user_b, "rls-b").await?;

    let visible: i64 = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        let count: i64 = db::query!("SELECT COUNT(*)::bigint FROM migration_batches")
            .scalar()
            .await?
            .unwrap_or(0);
        Ok(count)
    })
    .await?;
    assert_eq!(visible, 1);

    let cross_insert = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        insert_initial_batch(ws_b, user_b, "rls-cross").await
    })
    .await;
    assert!(
        cross_insert.is_err(),
        "FORCE RLS must reject cross-tenant migration batch writes"
    );

    let missing_force_rls: i64 = db::query!(
        "WITH expected(relname) AS (
             VALUES
             ('migration_batches'), ('migration_operations'), ('migration_operation_events'),
             ('migration_operation_dependencies'), ('migration_batch_events'), ('migration_source_artifacts'),
             ('migration_object_identities'), ('migration_objects'), ('migration_object_states'), ('migration_object_events'),
             ('migration_mappings'), ('migration_mapping_states'), ('migration_mapping_decisions'),
             ('migration_verification_input_snapshots'), ('migration_verification_reports'),
             ('migration_verification_report_inputs'), ('migration_control_totals'), ('migration_exceptions'),
             ('migration_verification_acceptances'), ('migration_target_links'),
             ('workspace_migration_states'), ('workspace_migration_state_events'),
             ('migration_parallel_run_comparisons'), ('migration_parallel_comparison_exceptions')
         )
         SELECT COUNT(*)::bigint
         FROM expected
         WHERE NOT EXISTS (
             SELECT 1
             FROM pg_class tables
             JOIN pg_namespace namespaces ON namespaces.oid = tables.relnamespace
             WHERE namespaces.nspname = current_schema()
               AND tables.relname = expected.relname
               AND tables.relrowsecurity
               AND tables.relforcerowsecurity
         )"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        missing_force_rls, 0,
        "every migration control-plane table must enable and force RLS"
    );
    Ok(())
}

#[laravel::test]
async fn migration_domain_rules_encode_blueprint_truthfulness_boundaries(app: Application) -> laravel::Result<()> {
    let _ = app;

    assert!(batch_transition_is_valid(
        MigrationBatchKind::InitialMigration,
        MigrationBatchStatus::Verified,
        MigrationBatchStatus::ParallelRunning
    ));
    assert!(!batch_transition_is_valid(
        MigrationBatchKind::DeltaRefresh,
        MigrationBatchStatus::ParallelRunning,
        MigrationBatchStatus::Normalizing
    ));
    assert!(operation_transition_is_valid(
        MigrationOperationStatus::Failed,
        MigrationOperationStatus::Running
    ));
    assert!(!operation_transition_is_valid(
        MigrationOperationStatus::Succeeded,
        MigrationOperationStatus::Running
    ));

    assert!(object_successor_is_linear(Some((1, true)), 2, true));
    assert!(!object_successor_is_linear(Some((1, true)), 3, true));
    assert!(link_successor_is_linear(Some(2), 3, true));
    assert!(!link_successor_is_linear(Some(2), 3, false));
    assert!(MigrationLinkAction::Referenced.valid_for_kind(MigrationLinkKind::Usage));
    assert!(!MigrationLinkAction::Created.valid_for_kind(MigrationLinkKind::Usage));

    assert!(post_commit_result_is_batch_verified(VerificationResult::Passed, false));
    assert!(post_commit_result_is_batch_verified(
        VerificationResult::DocumentedDifference,
        true
    ));
    assert!(!post_commit_result_is_batch_verified(
        VerificationResult::DocumentedDifference,
        false
    ));
    assert!(terminal_batch_blocks_chain(MigrationBatchStatus::Failed, None));
    assert!(!terminal_batch_blocks_chain(
        MigrationBatchStatus::Failed,
        Some(TerminalChainEffect::NonAuthoritative)
    ));
    assert!(terminal_batch_blocks_chain(
        MigrationBatchStatus::Remediating,
        Some(TerminalChainEffect::NonAuthoritative)
    ));

    let shadow = WorkspaceAuthorityState {
        authoritative_system: AuthoritySystem::QuickBooksOnline,
        interaction_mode: MigrationInteractionMode::QuickBooksAuthoritativeShadow,
        write_policy: Some(ParallelRunWritePolicy::HardReadOnly),
        comparison_epoch: 4,
    };
    assert!(shadow.valid_combination());
    assert!(shadow.hard_read_only());
    let drift = shadow
        .transition(
            AuthoritySystem::QuickBooksOnline,
            MigrationInteractionMode::QuickBooksAuthoritativeShadow,
            Some(ParallelRunWritePolicy::DriftAllowed),
        )
        .expect("valid write-policy transition");
    assert_eq!(drift.comparison_epoch, 5);
    assert!(!drift.hard_read_only());

    let trial = WorkspaceAuthorityState {
        authoritative_system: AuthoritySystem::QuickBooksOnline,
        interaction_mode: MigrationInteractionMode::MigrationTrial,
        write_policy: None,
        comparison_epoch: 4,
    };
    let opened_shadow = trial
        .transition(
            AuthoritySystem::QuickBooksOnline,
            MigrationInteractionMode::QuickBooksAuthoritativeShadow,
            Some(ParallelRunWritePolicy::HardReadOnly),
        )
        .expect("valid shadow activation");
    assert_eq!(opened_shadow.comparison_epoch, 5);

    let dependency = serde_json::json!({"name":"Cash","type":"Bank"});
    let reversed_dependency = serde_json::json!({"type":"Bank","name":"Cash"});
    assert_eq!(
        dependency_input_sha256(&dependency),
        dependency_input_sha256(&reversed_dependency),
        "dependency-input hashes must canonicalize object key ordering"
    );
    let hash = dependency_input_sha256(&dependency);
    assert!(!inherited_mapping_requires_reapproval(&hash, &hash));
    assert!(inherited_mapping_requires_reapproval(&hash, &sha(77)));
    Ok(())
}

#[laravel::test]
async fn object_state_transitions_require_exact_append_only_event_evidence(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-object-events").await?;
    let root = insert_initial_batch(ws, user, "object-event-root").await?;
    let identity = insert_identity(ws, root, "account", "qb-event-account").await?;
    let object = insert_object(ws, root, identity, "account", 1, None).await?;
    let state = str::uuid();
    let initial_correlation = str::uuid();
    db::query!(
        "INSERT INTO migration_object_states (
             id, workspace_id, object_identity_id, current_migration_object_id,
             disposition, actor_type, correlation_id
         ) VALUES ({state}, {ws}, {identity}, {object}, 'pending', 'user', {initial_correlation})"
    )
    .insert()
    .await?;

    let nonpending_identity = insert_identity(ws, root, "account", "qb-nonpending-account").await?;
    let nonpending_object = insert_object(ws, root, nonpending_identity, "account", 1, None).await?;
    let nonpending = db::query!(
        "INSERT INTO migration_object_states (
             id, workspace_id, object_identity_id, current_migration_object_id,
             disposition, actor_type, correlation_id
         ) VALUES (gen_random_uuid(), {ws}, {nonpending_identity}, {nonpending_object}, 'committed', 'user', {initial_correlation})"
    )
    .insert()
    .await;
    assert!(nonpending.is_err(), "object states must begin pending");

    let transition_correlation = str::uuid();
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let missing_event = db::query!(
        "UPDATE migration_object_states
         SET disposition = 'mapped', version = version + 1, updated_at = now(), correlation_id = {transition_correlation}
         WHERE workspace_id = {ws} AND id = {state}"
    )
    .statement()
    .await;
    assert!(
        missing_event.is_err(),
        "object disposition changes require exact append-only event evidence"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let other_root = insert_initial_batch(ws, user, "object-event-other-root").await?;
    let wrong_batch_event = db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             previous_disposition, next_disposition, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object}, {other_root}, 'disposition_change',
             'pending', 'mapped', 'user', {transition_correlation}
         )"
    )
    .insert()
    .await;
    assert!(
        wrong_batch_event.is_err(),
        "object events must belong to the exact object-version batch and root chain"
    );

    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             previous_disposition, next_disposition, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {identity}, {object}, {root}, 'disposition_change',
             'pending', 'mapped', 'user', {transition_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_object_states
         SET disposition = 'mapped', version = version + 1, updated_at = now(), correlation_id = {transition_correlation}
         WHERE workspace_id = {ws} AND id = {state}"
    )
    .statement()
    .await?;
    Ok(())
}

#[laravel::test]
async fn batch_chain_status_transitions_and_workspace_initialization_are_truthful(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-chain").await?;
    let root = insert_initial_batch(ws, user, "chain-root").await?;
    let other_root = insert_initial_batch(ws, user, "other-chain-root").await?;

    let state_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM workspace_migration_states
         WHERE workspace_id = {ws} AND current_authoritative_system = 'books'
           AND migration_interaction_mode = 'normal' AND parallel_run_write_policy IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        state_count, 1,
        "new workspaces initialize in books/normal authority state"
    );

    let mismatched_child = insert_batch(ws, user, "delta_refresh", Some(root), other_root, "mismatched-child").await;
    assert!(mismatched_child.is_err(), "child parent and root chain must match");

    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let no_event_transition = db::query!(
        "UPDATE migration_batches
         SET status = 'normalizing', version = version + 1
         WHERE workspace_id = {ws} AND id = {other_root}"
    )
    .statement()
    .await;
    assert!(
        no_event_transition.is_err(),
        "status transitions require exact append-only event evidence"
    );

    let invalid_transition = set_batch_status(ws, root, "committing").await;
    assert!(
        invalid_transition.is_err(),
        "batch cannot jump from received to committing"
    );
    set_batch_status(ws, root, "normalizing").await?;
    let backwards = set_batch_status(ws, root, "received").await;
    assert!(backwards.is_err(), "batch status cannot move backwards into received");
    Ok(())
}

#[laravel::test]
async fn corrective_remediation_requires_child_operations_and_exact_remediated_report(
    app: Application,
) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-remediation").await?;
    let root = insert_initial_batch(ws, user, "remediation-root").await?;
    advance_batch_to_verifying(ws, root).await?;

    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let missing_failure = set_batch_status(ws, root, "remediation_required").await;
    assert!(
        missing_failure.is_err(),
        "remediation requires failed or unresolved post-commit verification evidence"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let failed_report = insert_verification_report(ws, root, "post_commit_verification", "failed").await?;
    set_batch_status(ws, root, "remediation_required").await?;

    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let missing_child = set_batch_status(ws, root, "remediating").await;
    assert!(missing_child.is_err(), "remediating requires a corrective child batch");
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let corrective = insert_batch(ws, user, "corrective_remediation", Some(root), root, "corrective-child").await?;
    set_batch_status(ws, root, "remediating").await?;

    let operation = str::uuid();
    let operation_correlation = str::uuid();
    let request_hash = sha(9);
    db::query!(
        "INSERT INTO migration_operations (
             id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
             request_sha256, correlation_id, actor_type
         ) VALUES (
             {operation}, {ws}, {corrective}, 'reverse-committed-journal', 'reverse_committed_journal', 0,
             {request_hash}, {operation_correlation}, 'system'
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type,
             previous_status, next_status, previous_attempt_count, next_attempt_count, operation_version,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {corrective}, {operation}, 'status_transition',
             'pending', 'running', 0, 1, 2, 'system', {operation_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_operations
         SET status = 'running', attempt_count = 1, version = 2, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await?;
    let result_hash = sha(10);
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type,
             previous_status, next_status, previous_attempt_count, next_attempt_count,
             result_sha256, operation_version, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {corrective}, {operation}, 'status_transition',
             'running', 'succeeded', 1, 1, {result_hash}, 3, 'system', {operation_correlation}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_operations
         SET status = 'succeeded', result_sha256 = {result_hash}, version = 3, updated_at = now()
         WHERE workspace_id = {ws} AND id = {operation}"
    )
    .statement()
    .await?;

    advance_batch_to_verifying(ws, corrective).await?;
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let premature_parent_verification = set_batch_status(ws, root, "verifying").await;
    assert!(
        premature_parent_verification.is_err(),
        "parent cannot re-enter verification before the corrective child is verified"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    insert_verification_report(ws, corrective, "post_commit_verification", "passed").await?;
    set_batch_status(ws, corrective, "verified").await?;
    set_batch_status(ws, root, "verifying").await?;

    insert_verification_report(ws, root, "post_commit_verification", "passed").await?;
    db::query!("SET CONSTRAINTS ALL IMMEDIATE").statement().await?;
    let plain_passed = set_batch_status(ws, root, "verified").await;
    assert!(
        plain_passed.is_err(),
        "plain passed post-commit verification is insufficient once corrective remediation exists"
    );
    db::query!("SET CONSTRAINTS ALL DEFERRED").statement().await?;

    let correlation_id = str::uuid();
    let snapshot_hash = sha(39);
    let report_hash = sha(40);
    let corrective_input = str::uuid();
    db::query!(
        "INSERT INTO migration_verification_input_snapshots (
             id, workspace_id, batch_id, canonical_inputs_json, object_chain_heads_json,
             mapping_decisions_json, effective_target_links_json, target_references_json,
             verifier_version, rule_version, schema_version, canonical_snapshot_sha256,
             actor_type, correlation_id
         ) VALUES (
             {corrective_input}, {ws}, {corrective}, '{{}}'::jsonb, '[]'::jsonb,
             '[]'::jsonb, '[]'::jsonb, '[]'::jsonb,
             'v1', 'v1', 'v1', {snapshot_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let unproven_remediation = db::query!(
        "INSERT INTO migration_verification_reports (
             id, workspace_id, batch_id, verification_type, verifier_version, rules_version,
             started_at, finished_at, overall_result, critical_count, blocking_count,
             summary_json, report_sha256, actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, 'post_commit_verification', 'v1', 'v1',
             now(), now(), 'passed_with_remediation', 0, 0,
             '{{}}'::jsonb, {report_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        unproven_remediation.is_err(),
        "passed-with-remediation reports require exact corrective provenance columns"
    );

    let remediation_report = str::uuid();
    db::query!(
        "INSERT INTO migration_verification_reports (
             id, workspace_id, batch_id, verification_type, verifier_version, rules_version,
             started_at, finished_at, overall_result, corrective_remediation_batch_id,
             remediates_verification_report_id, critical_count, blocking_count,
             summary_json, report_sha256, actor_type, correlation_id
         ) VALUES (
             {remediation_report}, {ws}, {root}, 'post_commit_verification', 'v1', 'v1',
             now(), now(), 'passed_with_remediation', {corrective}, {failed_report}, 0, 0,
             '{{}}'::jsonb, {report_hash}, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_verification_report_inputs (
             id, workspace_id, verification_report_id, input_snapshot_id, position
         ) VALUES (gen_random_uuid(), {ws}, {remediation_report}, {corrective_input}, 1)"
    )
    .insert()
    .await?;
    set_batch_status(ws, root, "verified").await?;
    Ok(())
}

#[laravel::test]
async fn workspace_migration_onboarding_requires_empty_production_ledger(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (empty_ws, user) = setup_workspace("migration-empty-onboarding").await?;
    let empty_state: Uuid = db::query!("SELECT id FROM workspace_migration_states WHERE workspace_id = {empty_ws}")
        .scalar()
        .await?
        .expect("empty workspace migration state");
    let empty_event = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_migration_state_events (
             id, workspace_id, workspace_migration_state_id, event_type,
             previous_authoritative_system, next_authoritative_system,
             previous_interaction_mode, next_interaction_mode, comparison_epoch,
             actor_type, correlation_id
         ) VALUES (
             {empty_event}, {empty_ws}, {empty_state}, 'authority_transition',
             'books', 'quickbooks_online', 'normal', 'migration_trial', 0,
             'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE workspace_migration_states
         SET current_authoritative_system = 'quickbooks_online', migration_interaction_mode = 'migration_trial',
             version = version + 1, updated_at = now(), actor_type = 'user', actor_user_id = {user}, correlation_id = {correlation_id}
         WHERE workspace_id = {empty_ws} AND id = {empty_state}"
    )
    .statement()
    .await?;

    let (occupied_ws, occupied_user) = setup_workspace("migration-occupied-onboarding").await?;
    db::query!(
        "INSERT INTO journal_headers (
             id, workspace_id, entry_number, entry_date, transaction_type, status, description, currency_code, created_by
         ) VALUES (
             gen_random_uuid(), {occupied_ws}, 'MIGRATION-Q9-PROBE', DATE '2026-11-30', 'journal', 'draft',
             'existing production ledger probe', 'PHP', {occupied_user}
         )"
    )
    .insert()
    .await?;
    let occupied_state: Uuid =
        db::query!("SELECT id FROM workspace_migration_states WHERE workspace_id = {occupied_ws}")
            .scalar()
            .await?
            .expect("occupied workspace migration state");
    let occupied_event = str::uuid();
    db::query!(
        "INSERT INTO workspace_migration_state_events (
             id, workspace_id, workspace_migration_state_id, event_type,
             previous_authoritative_system, next_authoritative_system,
             previous_interaction_mode, next_interaction_mode, comparison_epoch,
             actor_type, correlation_id
         ) VALUES (
             {occupied_event}, {occupied_ws}, {occupied_state}, 'authority_transition',
             'books', 'quickbooks_online', 'normal', 'migration_trial', 0,
             'user', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let onboarding = db::query!(
        "UPDATE workspace_migration_states
         SET current_authoritative_system = 'quickbooks_online', migration_interaction_mode = 'migration_trial',
             version = version + 1, updated_at = now(), actor_type = 'user', actor_user_id = {occupied_user}, correlation_id = {correlation_id}
         WHERE workspace_id = {occupied_ws} AND id = {occupied_state}"
    )
    .statement()
    .await;
    assert!(
        onboarding.is_err(),
        "migration onboarding must reject workspaces with production ledger rows"
    );
    Ok(())
}

#[laravel::test]
async fn object_state_must_advance_to_inserted_chain_head_in_same_transaction(app: Application) -> laravel::Result<()> {
    use laravel::db::sqlx::{Connection as SqlxConnection, postgres::PgConnection, query, query_scalar};

    let _ = app;
    let database: String = db::query!("SELECT current_database() AS name")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("current database missing"))?;
    let base_url = std::env::var("DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .or_else(|| {
            std::fs::read_to_string(".env").ok().and_then(|env| {
                env.lines()
                    .find_map(|line| line.strip_prefix("DATABASE_URL=").map(str::to_string))
            })
        })
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL missing"))?;
    let prefix = base_url
        .rsplit_once('/')
        .map(|(prefix, _)| prefix)
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL must include a database path"))?;
    let mut connection = PgConnection::connect(&format!("{prefix}/{database}"))
        .await
        .map_err(|error| laravel::Error::msg(format!("connect raw migration test database: {error}")))?;
    let sqlx_failure =
        |context: &str, error: laravel::db::sqlx::Error| laravel::Error::msg(format!("{context}: {error}"));
    query("BEGIN")
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("begin object-state probe", error))?;

    let email = format!("migration-object-state-{}@example.test", str::uuid());
    let user_id: i64 = query_scalar(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Migration Tester', $1, 'password', now(), now())
         RETURNING id",
    )
    .bind(email)
    .fetch_one(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert migration test user", error))?;
    let ws = str::uuid();
    let slug = format!("migration-object-state-{}", str::uuid());
    query("INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by) VALUES ($1, 'Migration Test Co', $2, 'PHP', 'Asia/Manila', $3)")
        .bind(ws)
        .bind(slug)
        .bind(user_id)
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert migration test workspace", error))?;

    let root = str::uuid();
    let batch_correlation = str::uuid();
    query(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, functional_currency, timezone, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             $1, $2, 'initial_migration', NULL, $1, 'file_export', 'full_history',
             DATE '2026-11-30', 'PHP', 'Asia/Manila', '{}'::jsonb, $3,
             'object-state-root', $4, 'user', $5
         )",
    )
    .bind(root)
    .bind(ws)
    .bind(sha(7))
    .bind(batch_correlation)
    .bind(user_id)
    .execute(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert migration root batch", error))?;

    let identity = str::uuid();
    query(
        "INSERT INTO migration_object_identities (
             id, workspace_id, root_batch_id, introduced_batch_id, source_object_type,
             source_object_identity_key, identity_basis
         ) VALUES ($1, $2, $3, $3, 'account', 'qb-state-account', 'stable_source_id')",
    )
    .bind(identity)
    .bind(ws)
    .bind(root)
    .execute(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert migration object identity", error))?;

    let insert_object_sql = "INSERT INTO migration_objects (
         id, workspace_id, batch_id, object_identity_id, object_version_number,
         supersedes_migration_object_id, presence_state, source_object_type, source_object_id,
         canonical_payload_json, payload_sha256, parse_status, normalization_status,
         object_dedupe_sha256, actor_type, correlation_id
     ) VALUES (
         $1, $2, $3, $4, $5, $6, 'present', 'account', 'qb-1',
         '{}'::jsonb, $7, 'parsed', 'normalized', $8, 'system', $9
     )";
    let v1 = str::uuid();
    query(insert_object_sql)
        .bind(v1)
        .bind(ws)
        .bind(root)
        .bind(identity)
        .bind(1_i32)
        .bind(None::<Uuid>)
        .bind(sha(11))
        .bind(sha(12))
        .bind(str::uuid())
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert migration object v1", error))?;
    query(
        "INSERT INTO migration_object_states (
             id, workspace_id, object_identity_id, current_migration_object_id,
             disposition, actor_type, correlation_id
         ) VALUES ($1, $2, $3, $4, 'pending', 'system', $5)",
    )
    .bind(str::uuid())
    .bind(ws)
    .bind(identity)
    .bind(v1)
    .bind(str::uuid())
    .execute(&mut connection)
    .await
    .map_err(|error| sqlx_failure("insert migration object state", error))?;

    query(insert_object_sql)
        .bind(str::uuid())
        .bind(ws)
        .bind(root)
        .bind(identity)
        .bind(2_i32)
        .bind(Some(v1))
        .bind(sha(11))
        .bind(sha(12))
        .bind(str::uuid())
        .execute(&mut connection)
        .await
        .map_err(|error| sqlx_failure("insert migration object v2", error))?;
    let commit = query("COMMIT").execute(&mut connection).await;
    assert!(
        commit.is_err(),
        "inserting a new head without advancing object state must fail by commit"
    );
    let _ = query("ROLLBACK").execute(&mut connection).await;
    Ok(())
}

#[laravel::test]
async fn parallel_comparisons_carry_exact_epoch_policy_event_provenance(app: Application) -> laravel::Result<()> {
    let _ = app;
    let (ws, user) = setup_workspace("migration-comparison").await?;
    let root = insert_initial_batch(ws, user, "comparison-root").await?;
    let state_id: Uuid = db::query!("SELECT id FROM workspace_migration_states WHERE workspace_id = {ws}")
        .scalar()
        .await?
        .expect("workspace migration state");
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_migration_state_events (
             id, workspace_id, workspace_migration_state_id, event_type,
             next_authoritative_system, next_interaction_mode, next_write_policy,
             comparison_epoch, actor_type, correlation_id
         ) VALUES (
             {event_id}, {ws}, {state_id}, 'authority_transition',
             'quickbooks_online', 'quickbooks_authoritative_shadow', 'hard_read_only',
             1, 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let qb_artifact = insert_source_artifact(ws, root, 50).await?;
    let books_artifact = insert_source_artifact(ws, root, 51).await?;
    let comparison_id = str::uuid();
    let qb_hash = sha(50);
    let books_hash = sha(51);
    let comparison_hash = sha(52);
    db::query!(
        "INSERT INTO migration_parallel_run_comparisons (
             id, workspace_id, root_batch_id, comparison_period_start, comparison_period_end,
             currency_code, comparison_epoch, parallel_run_write_policy, authority_transition_event_id,
             quickbooks_snapshot_artifact_id, books_snapshot_artifact_id,
             quickbooks_snapshot_sha256, books_snapshot_sha256, quickbooks_compared_at, books_compared_at,
             compared_at, canonical_deltas_json, canonical_comparison_sha256, drift_classification,
             actor_type, correlation_id
         ) VALUES (
             {comparison_id}, {ws}, {root}, DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 1, 'hard_read_only', {event_id},
             {qb_artifact}, {books_artifact},
             {qb_hash}, {books_hash}, now(), now(), now(),
             '{{}}'::jsonb, {comparison_hash}, 'none', 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;

    let wrong_policy = db::query!(
        "INSERT INTO migration_parallel_run_comparisons (
             id, workspace_id, root_batch_id, comparison_period_start, comparison_period_end,
             currency_code, comparison_epoch, parallel_run_write_policy, authority_transition_event_id,
             quickbooks_snapshot_artifact_id, books_snapshot_artifact_id,
             quickbooks_snapshot_sha256, books_snapshot_sha256, quickbooks_compared_at, books_compared_at,
             compared_at, canonical_deltas_json, canonical_comparison_sha256, drift_classification,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 1, 'drift_allowed', {event_id},
             {qb_artifact}, {books_artifact},
             {qb_hash}, {books_hash}, now(), now(), now(),
             '{{}}'::jsonb, {comparison_hash}, 'none', 'system', {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        wrong_policy.is_err(),
        "comparison policy must match the exact epoch-opening event"
    );

    let immutable = db::query!(
        "UPDATE migration_parallel_run_comparisons SET drift_classification = 'unresolved'
         WHERE workspace_id = {ws} AND id = {comparison_id}"
    )
    .statement()
    .await;
    assert!(immutable.is_err(), "parallel comparison evidence must be immutable");

    let exception_id = str::uuid();
    db::query!(
        "INSERT INTO migration_exceptions (
             id, workspace_id, batch_id, severity, reason_code, status, owner_explanation,
             actor_type, correlation_id
         ) VALUES (
             {exception_id}, {ws}, {root}, 'warning', 'comparison_difference', 'open',
             'comparison exception probe', 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_parallel_comparison_exceptions (id, workspace_id, comparison_id, migration_exception_id)
         VALUES (gen_random_uuid(), {ws}, {comparison_id}, {exception_id})"
    )
    .insert()
    .await?;

    let other_root = insert_initial_batch(ws, user, "comparison-exception-other-root").await?;
    let other_exception = str::uuid();
    db::query!(
        "INSERT INTO migration_exceptions (
             id, workspace_id, batch_id, severity, reason_code, status, owner_explanation,
             actor_type, correlation_id
         ) VALUES (
             {other_exception}, {ws}, {other_root}, 'warning', 'comparison_difference', 'open',
             'cross-chain comparison exception probe', 'system', {correlation_id}
         )"
    )
    .insert()
    .await?;
    let cross_chain = db::query!(
        "INSERT INTO migration_parallel_comparison_exceptions (id, workspace_id, comparison_id, migration_exception_id)
         VALUES (gen_random_uuid(), {ws}, {comparison_id}, {other_exception})"
    )
    .insert()
    .await;
    assert!(
        cross_chain.is_err(),
        "parallel comparison exception links must stay within the comparison root chain"
    );
    Ok(())
}
