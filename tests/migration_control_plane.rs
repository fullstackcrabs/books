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
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, import_lane, migration_mode,
             cutoff_date, functional_currency, timezone, batch_config_json, batch_config_sha256,
             idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {id}, {workspace_id}, {kind}, {parent_batch_id}, {root_batch_id}, 'file_export', 'full_history',
             DATE '2026-11-30', 'PHP', 'Asia/Manila', {config}, {config_hash},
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
        let event_id = str::uuid();
        let correlation_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type, previous_status, next_status,
                 actor_type, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, {next_status},
                 'system', {correlation_id}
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

async fn insert_account_ownership_link(
    workspace_id: Uuid,
    identity_id: Uuid,
    object_id: Uuid,
    account_id: Uuid,
    version: i32,
    supersedes: Option<Uuid>,
    assertion_state: &str,
) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, account_id, action, assertion_state, actor_type, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {identity_id}, {object_id}, 'ownership', 'account', 'primary',
             {version}, {supersedes}, {account_id}, 'created', {assertion_state}, 'system', {correlation_id}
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

    let first = insert_account_ownership_link(ws, identity_a, object_a, account, 1, None, "linked").await?;
    let conflicting = insert_account_ownership_link(ws, identity_b, object_b, account, 1, None, "linked").await;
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

    let retracted =
        insert_account_ownership_link(ws, identity_a, object_a, account, 2, Some(first), "retracted_error").await?;
    assert_ne!(retracted, first);
    let after_retraction = insert_account_ownership_link(ws, identity_b, object_b, account, 1, None, "linked").await;
    assert!(
        after_retraction.is_ok(),
        "retracted ownership must free the target for correction"
    );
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
                 actor_type, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, 'failed',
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
                 actor_type, correlation_id
             ) VALUES (
                 {classification_event_id}, {workspace_id}, {batch_id}, 'terminal_chain_effect_classified',
                 NULL, 'non_authoritative', 'system', {correlation_id}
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
    let hash = dependency_input_sha256(&dependency);
    assert!(!inherited_mapping_requires_reapproval(&hash, &hash));
    assert!(inherited_mapping_requires_reapproval(&hash, &sha(77)));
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

    let comparison_id = str::uuid();
    let qb_hash = sha(50);
    let books_hash = sha(51);
    let comparison_hash = sha(52);
    db::query!(
        "INSERT INTO migration_parallel_run_comparisons (
             id, workspace_id, root_batch_id, comparison_period_start, comparison_period_end,
             currency_code, comparison_epoch, parallel_run_write_policy, authority_transition_event_id,
             quickbooks_snapshot_sha256, books_snapshot_sha256, quickbooks_compared_at, books_compared_at,
             compared_at, canonical_deltas_json, canonical_comparison_sha256, drift_classification,
             actor_type, correlation_id
         ) VALUES (
             {comparison_id}, {ws}, {root}, DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 1, 'hard_read_only', {event_id},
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
             quickbooks_snapshot_sha256, books_snapshot_sha256, quickbooks_compared_at, books_compared_at,
             compared_at, canonical_deltas_json, canonical_comparison_sha256, drift_classification,
             actor_type, correlation_id
         ) VALUES (
             gen_random_uuid(), {ws}, {root}, DATE '2026-11-01', DATE '2026-11-30',
             'PHP', 1, 'drift_allowed', {event_id},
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
    Ok(())
}
