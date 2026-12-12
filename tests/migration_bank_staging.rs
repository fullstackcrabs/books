use std::io::{Cursor, Write};

use app::migration::bank_staging::{BankStagingResult, BankTransactionStagingService};
use app::migration::dependency_input_sha256;
use app::migration::journal_history::{JournalHistoryCommitResult, MigrationJournalHistoryService};
use app::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use app::migration::reference_data::ReferenceDataApplicationService;
use app::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
use app::migration::verification::{MigrationVerificationService, VerificationAcceptanceInput};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

type VerificationControlRow = (String, String, Option<String>, Option<i64>, Option<i64>);

type StagedItemRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Uuid,
    String,
);

async fn create_user(email: &str) -> User {
    let password = Password::from("BankStaging!2026");
    create!(User {
        name: "Bank Staging Tester",
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn workspace(app: &Application, slug: &str) -> (Uuid, User) {
    let user = create_user(&format!("{slug}@example.com")).await;
    let response = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": slug,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    let workspace_id = response.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    (workspace_id, user)
}

fn zip_files(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in files {
            writer.start_file(name, options).expect("start zip file");
            writer.write_all(&bytes).expect("write zip file");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn accounts_csv() -> &'static str {
    concat!(
        "QuickBooks Accounts Export\n",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n"
    )
}

fn two_account_csv() -> &'static str {
    concat!(
        "QuickBooks Accounts Export\n",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n",
        "Savings Account,10200,asset,bank,php,Metrobank,1122\n"
    )
}

fn bank_csv() -> &'static str {
    concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-000001,2026-11-01,Customer deposit,100.12345678,QBREF-20261101-A,Customer Co,Cash on Hand,php\n",
        "BTXN-000002,2026-11-02,Supplier withdrawal,-25.00000001,QBREF-20261102-B,Supplier Co,Cash on Hand,php\n"
    )
}

fn duplicate_bank_csv() -> &'static str {
    concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-DUP001,2026-11-01,Duplicate deposit,10.00000001,QBREF-DUP-001,Customer Co,Cash on Hand,php\n",
        "BTXN-DUP001,2026-11-01,Duplicate deposit,10.00000001,QBREF-DUP-001,Customer Co,Cash on Hand,php\n"
    )
}

fn fixture_zip(accounts: &str, bank: &str) -> Vec<u8> {
    zip_files(vec![
        ("Accounts.csv", accounts.as_bytes().to_vec()),
        ("Bank.csv", bank.as_bytes().to_vec()),
    ])
}

async fn import_bytes(workspace_id: Uuid, user: &User, key: &str, bytes: Vec<u8>) -> laravel::Result<Uuid> {
    let actor_user_id = user.id as i64;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: "bank-staging.zip".to_string(),
        content_type: Some("application/zip".to_string()),
        bytes,
        idempotency_key: key.to_string(),
        migration_mode: "full_history".to_string(),
        cutoff_date: Date::new(2026, 11, 30).expect("date"),
        source_product_region: None,
    };
    let result = with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationSnapshotImportService::import(input).await,
    )
    .await?;
    Ok(result.batch_id)
}

async fn generate(workspace_id: Uuid, batch_id: Uuid, user_id: i64) -> laravel::Result<()> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        MigrationMappingReviewService::generate_proposals(workspace_id, batch_id, user_id).await
    })
    .await?;
    Ok(())
}

async fn mapping_details(workspace_id: Uuid, mapping_id: Uuid) -> laravel::Result<(i32, String, Option<Uuid>)> {
    let version: i32 = db::query!(
        "SELECT mapping_version FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("mapping version");
    let hash: String = db::query!(
        "SELECT dependency_input_sha256 FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .expect("mapping hash");
    let target: Option<Uuid> = db::query!(
        "SELECT proposed_target_id FROM migration_mappings WHERE workspace_id = {workspace_id} AND id = {mapping_id}"
    )
    .scalar()
    .await?
    .flatten();
    Ok((version, hash, target))
}

async fn signoff(
    workspace_id: Uuid,
    user: &User,
    mapping_id: Uuid,
    decision_type: &str,
    decision_target_type: Option<String>,
    decision_target_id: Option<Uuid>,
) -> laravel::Result<()> {
    let (version, hash, _) = mapping_details(workspace_id, mapping_id).await?;
    let input = MappingSignoffInput {
        workspace_id,
        actor_user_id: user.id as i64,
        mapping_id,
        expected_mapping_version: version,
        expected_dependency_input_sha256: hash,
        decision_type: decision_type.to_string(),
        decision_target_type,
        decision_target_id,
        resolution_reason: Some("bank-staging test approval".to_string()),
        accountant_note: None,
        decision_evidence_json: None,
        idempotency_key: format!("bank-staging-signoff-{mapping_id}"),
    };
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await?;
    Ok(())
}

async fn mapping_ids_for_dependency(
    workspace_id: Uuid,
    subject_type: &str,
    dependency_key: &str,
    dependency_value: &str,
) -> laravel::Result<Vec<Uuid>> {
    let ids: Vec<Uuid> = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND dependency_input_json ->> {dependency_key} = {dependency_value}
         ORDER BY root_batch_id, mapping_version, created_at, id"
    )
    .select_as()
    .await?;
    if ids.is_empty() {
        return Err(laravel::Error::msg(format!(
            "mapping missing for {subject_type} {dependency_key}={dependency_value}"
        )));
    }
    Ok(ids)
}

async fn approve_financial_fixture(workspace_id: Uuid, user: &User, account_numbers: &[&str]) -> laravel::Result<()> {
    for account_number in account_numbers {
        let account_number = *account_number;
        for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", account_number).await? {
            let existing_target: Option<Uuid> = db::query!(
                "SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}"
            )
            .scalar()
            .await?;
            if let Some(target) = existing_target {
                signoff(
                    workspace_id,
                    user,
                    mapping,
                    "reuse_existing",
                    Some("account".to_string()),
                    Some(target),
                )
                .await?;
            } else {
                signoff(workspace_id, user, mapping, "create_new", None, None).await?;
            }
        }
        for mapping in
            mapping_ids_for_dependency(workspace_id, "financial_account", "ledger_account_key", account_number).await?
        {
            signoff(workspace_id, user, mapping, "create_new", None, None).await?;
        }
    }
    Ok(())
}

async fn transition_batch(workspace_id: Uuid, batch_id: Uuid, next_status: &str) -> laravel::Result<()> {
    let next_status = next_status.to_string();
    db::transaction(async move |tx| {
        let previous_status: String = db::query!(
            tx,
            "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("migration batch missing"))?;
        let verification_report_id: Option<Uuid> = if next_status == "ready_for_commit" {
            db::query!(
                tx,
                "SELECT id FROM migration_verification_reports
                 WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
                   AND verification_type = 'pre_commit_validation' AND overall_result = 'passed'
                 ORDER BY created_at DESC, id DESC LIMIT 1"
            )
            .scalar()
            .await?
        } else {
            None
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
    .await
}

async fn insert_passed_precommit_report(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    let input_snapshot = str::uuid();
    let report = str::uuid();
    let correlation_id = str::uuid();
    let snapshot_hash = dependency_input_sha256(&json!({"test": "bank-staging-input"}));
    let report_hash = dependency_input_sha256(&json!({"test": "bank-staging-report"}));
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
                 'test', 'test', 'test', {snapshot_hash}, 'system', {correlation_id}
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
                 {report}, {workspace_id}, {batch_id}, 'pre_commit_validation', 'test', 'test',
                 now(), now(), 'passed', 0, 0,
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
    .await
}

async fn advance_to_committing(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    transition_batch(workspace_id, batch_id, "validating").await?;
    insert_passed_precommit_report(workspace_id, batch_id).await?;
    transition_batch(workspace_id, batch_id, "ready_for_commit").await?;
    transition_batch(workspace_id, batch_id, "committing").await
}

async fn apply_reference_data(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<()> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| ReferenceDataApplicationService::apply(workspace_id, batch_id, user.id as i64).await,
    )
    .await?;
    Ok(())
}

async fn stage(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<BankStagingResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| BankTransactionStagingService::stage(workspace_id, batch_id, user.id as i64).await,
    )
    .await
}

async fn prepare_batch(
    app: &Application,
    slug: &str,
    accounts: &str,
    bank: &str,
    account_numbers: &[&str],
) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        fixture_zip(accounts, bank),
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_financial_fixture(workspace_id, &user, account_numbers).await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    Ok((workspace_id, user, batch_id))
}

async fn prepare_verification_batch(
    app: &Application,
    slug: &str,
    accounts: &str,
    bank: &str,
    account_numbers: &[&str],
) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        fixture_zip(accounts, bank),
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_financial_fixture(workspace_id, &user, account_numbers).await?;
    for currency_mapping in mapping_ids_for_subject_key(workspace_id, "currency", "currency:PHP").await? {
        signoff(workspace_id, &user, currency_mapping, "create_new", None, None).await?;
    }
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    Ok((workspace_id, user, batch_id))
}

#[laravel::test]
async fn bank_transaction_staging_materializes_exact_rows_links_replays_and_writes_no_journals(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_batch(&app, "bank-stage-basic", accounts_csv(), bank_csv(), &["10100"]).await?;
    let path = format!("/w/bank-stage-basic/migration/batches/{batch_id}/bank-transaction-staging");

    let unauthenticated = app.post(&path).json(json!({})).await;
    unauthenticated.assert_status(401);
    let viewer = create_user("bank-stage-viewer@example.com").await;
    let viewer_member_id = str::uuid();
    let viewer_id = viewer.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({viewer_member_id}, {workspace_id}, {viewer_id}, 'viewer')"
    )
    .insert()
    .await?;
    let forbidden = app.post(&path).acting_as(&viewer).json(json!({})).await;
    forbidden.assert_status(403);
    let outsider = create_user("bank-stage-outsider@example.com").await;
    let cross_tenant = app.post(&path).acting_as(&outsider).json(json!({})).await;
    cross_tenant.assert_status(403);

    let journal_headers_before: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let missing_path = format!(
        "/w/bank-stage-basic/migration/batches/{}/bank-transaction-staging",
        str::uuid()
    );
    let missing = app.post(&missing_path).acting_as(&user).json(json!({})).await;
    missing.assert_status(404);

    let first_path = path.clone();
    let second_path = path.clone();
    let first = async { app.post(&first_path).acting_as(&user).json(json!({})).await };
    let second = async { app.post(&second_path).acting_as(&user).json(json!({})).await };
    let (first_response, second_response) = tokio::join!(first, second);
    let mut statuses = [first_response.status(), second_response.status()];
    statuses.sort();
    assert_eq!(statuses, [200, 201], "concurrent staging statuses: {statuses:?}");
    let created_response = if first_response.status() == 201 {
        first_response
    } else {
        second_response
    };
    let result: BankStagingResult =
        serde_json::from_value(created_response.json()["staging"].clone()).expect("staging response");
    assert!(!result.idempotent_replay);
    assert_eq!(result.envelope_count, 2);
    assert_eq!(result.item_count, 2);
    assert_eq!(result.target_link_count, 6);
    assert_eq!(result.outcomes.len(), 2);

    let financial_account_id: Uuid = db::query!(
        "SELECT financial.id FROM financial_accounts financial
         JOIN accounts ledger ON ledger.workspace_id = financial.workspace_id AND ledger.id = financial.account_id
         WHERE financial.workspace_id = {workspace_id} AND ledger.account_number = '10100'"
    )
    .scalar()
    .await?
    .expect("applied financial account");
    assert!(
        result
            .outcomes
            .iter()
            .all(|outcome| outcome.financial_account_id == financial_account_id)
    );
    assert!(result.outcomes.iter().all(|outcome| {
        outcome.object_version_number == 1
            && outcome.object_dedupe_sha256.len() == 64
            && outcome.normalized_payload_sha256.len() == 64
            && outcome.payload_sha256.len() == 64
    }));

    let mut rows: Vec<StagedItemRow> = db::query!(
        "SELECT item.transaction_date::text, item.description, item.amount::text, item.currency_code,
                item.direction, item.review_state, item.commit_state, item.committed_journal_id::text,
                item.envelope_id, item.external_line_id
         FROM ingestion_items item
         WHERE item.workspace_id = {workspace_id}
         ORDER BY item.transaction_date ASC, item.external_line_id ASC"
    )
    .select_as()
    .await?;
    rows.sort();
    assert_eq!(rows.len(), 2);
    for (_, _, amount, currency, direction, review_state, commit_state, committed_journal, _, external_line_id) in &rows
    {
        assert_eq!(currency, "PHP");
        assert!(matches!(review_state.as_str(), "unreviewed" | "needs_review"));
        assert_eq!(commit_state, "not_ready");
        assert!(committed_journal.is_none());
        assert!(external_line_id.starts_with("BTXN-00000"));
        if direction == "inflow" {
            assert_eq!(amount, "100.12345678");
        } else {
            assert_eq!(direction, "outflow");
            assert_eq!(amount, "-25.00000001");
        }
    }

    let envelope_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_envelopes
         WHERE workspace_id = {workspace_id}
           AND source_channel = 'connector'
           AND target_kind = 'ledger_transaction_candidate'
           AND financial_account_id = {financial_account_id}
           AND ingestion_state = 'normalized'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(envelope_count, 2);
    let received_events: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_events
         WHERE workspace_id = {workspace_id} AND event_type = 'envelope.received'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let item_events: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_events
         WHERE workspace_id = {workspace_id} AND event_type = 'item.normalized'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(received_events, 2);
    assert_eq!(item_events, 2);
    for state in ["normalizing", "normalized"] {
        let count: i64 = db::query!(
            "SELECT COUNT(*)::bigint FROM ingestion_events
             WHERE workspace_id = {workspace_id}
               AND event_type = 'envelope.ingestion_state_changed'
               AND next_state = {state}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        assert_eq!(count, 2);
    }

    let journal_headers_after: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let journal_lines_after: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_lines WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(journal_headers_after, journal_headers_before);
    assert_eq!(journal_lines_after, 0);
    let statement_lines: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let reconciliations: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM reconciliations WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(statement_lines, 0);
    assert_eq!(reconciliations, 0);

    let ownership_envelopes: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id} AND link_kind = 'ownership' AND target_type = 'ingestion_envelope'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let ownership_items: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id} AND link_kind = 'ownership' AND target_type = 'ingestion_item'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let usage_financial: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id} AND link_kind = 'usage' AND target_type = 'financial_account'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(ownership_envelopes, 2);
    assert_eq!(ownership_items, 2);
    assert_eq!(usage_financial, 2);

    let raw_metadata: Vec<Value> = db::query!(
        "SELECT raw_payload FROM ingestion_items WHERE workspace_id = {workspace_id} ORDER BY external_line_id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(raw_metadata.len(), 2);
    for raw in raw_metadata {
        assert_eq!(raw["schema"], "bank-transaction-staging-v1");
        assert_eq!(raw["migration"]["batch_id"], json!(batch_id));
        assert!(raw["migration"]["object_identity_id"].as_str().is_some());
        assert!(raw["migration"]["migration_object_id"].as_str().is_some());
        assert_eq!(raw["migration"]["object_version_number"], json!(1));
        assert!(
            raw["migration"]["payload_sha256"]
                .as_str()
                .is_some_and(|v| v.len() == 64)
        );
        assert!(
            raw["migration"]["object_dedupe_sha256"]
                .as_str()
                .is_some_and(|v| v.len() == 64)
        );
        assert!(raw["migration"]["raw_artifact_id"].as_str().is_some());
        assert!(raw["migration"]["source_object_identity_key"].as_str().is_some());
    }

    let operation_id = result.operation_id;
    let reference_dependency_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_operation_dependencies dependency
         JOIN migration_operations depended
           ON depended.workspace_id = dependency.workspace_id
          AND depended.id = dependency.depends_on_operation_id
         WHERE dependency.workspace_id = {workspace_id}
           AND dependency.operation_id = {operation_id}
           AND depended.operation_type = 'apply_reference_data'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(reference_dependency_count, 1);
    let committed_objects: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_object_states state
         JOIN migration_objects objects
           ON objects.workspace_id = state.workspace_id
          AND objects.id = state.current_migration_object_id
         WHERE state.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND objects.source_object_type = 'bank_transaction'
           AND state.disposition = 'committed'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(committed_objects, 2);

    let replay_response = app.post(&path).acting_as(&user).json(json!({})).await;
    replay_response.assert_status(200);
    let replay: BankStagingResult =
        serde_json::from_value(replay_response.json()["staging"].clone()).expect("replay response");
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, result.operation_id);
    assert_eq!(replay.outcomes, result.outcomes);
    let item_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'stage_bank_transactions'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(item_count, 2);
    assert_eq!(operation_count, 1);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_flags_exact_duplicates_for_review_without_merging(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-duplicates",
        accounts_csv(),
        duplicate_bank_csv(),
        &["10100"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 2);
    let rows: Vec<(String, Value)> = db::query!(
        "SELECT review_state, duplicate_metadata
         FROM ingestion_items WHERE workspace_id = {workspace_id} ORDER BY external_line_id ASC, id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(rows.len(), 2);
    for (review_state, metadata) in rows {
        assert_eq!(review_state, "needs_review");
        assert_eq!(metadata["duplicate_detected"], json!(true));
        assert_eq!(
            metadata["migration"]["batch_duplicate_object_identity_ids"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
    }
    let distinct_ids = result
        .outcomes
        .iter()
        .map(|outcome| outcome.item_id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(distinct_ids.len(), 2);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_resolves_multiple_financial_account_scopes(app: Application) -> laravel::Result<()> {
    let multi_bank = concat!(
        "transaction_id,date,description,amount,reference,account,currency\n",
        "BTXN-CASH001,2026-11-01,Cash deposit,10.00000001,QBREF-CASH-001,Cash on Hand,php\n",
        "BTXN-SAVE001,2026-11-02,Savings withdrawal,-20.00000002,QBREF-SAVE-001,Savings Account,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-scopes",
        two_account_csv(),
        multi_bank,
        &["10100", "10200"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 2);
    let rows: Vec<(String, String)> = db::query!(
        "SELECT item.external_line_id, ledger.account_number
         FROM ingestion_items item
         JOIN ingestion_envelopes envelope
           ON envelope.workspace_id = item.workspace_id AND envelope.id = item.envelope_id
         JOIN financial_accounts financial
           ON financial.workspace_id = envelope.workspace_id AND financial.id = envelope.financial_account_id
         JOIN accounts ledger
           ON ledger.workspace_id = financial.workspace_id AND ledger.id = financial.account_id
         WHERE item.workspace_id = {workspace_id}
         ORDER BY item.external_line_id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(
        rows,
        vec![
            ("BTXN-CASH001".to_string(), "10100".to_string()),
            ("BTXN-SAVE001".to_string(), "10200".to_string()),
        ]
    );
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_fail_closed_for_missing_scope_currency_and_malformed_rows(
    app: Application,
) -> laravel::Result<()> {
    let missing_scope = "transaction_id,date,description,amount,currency\nBTXN-NOSCOPE,2026-11-01,No scope,1,php\n";
    let (workspace_id, user, batch_id) =
        prepare_batch(&app, "bank-stage-no-scope", accounts_csv(), missing_scope, &["10100"]).await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("missing scope must fail");
    assert!(err.to_string().contains("no unique financial-account scope"), "{err}");

    let currency_mismatch = concat!(
        "transaction_id,date,description,amount,account,currency\n",
        "BTXN-USD001,2026-11-01,USD row,1,Cash on Hand,USD\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-currency",
        accounts_csv(),
        currency_mismatch,
        &["10100"],
    )
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("currency mismatch must fail");
    assert!(
        err.to_string()
            .contains("does not match its resolved financial-account currency"),
        "{err}"
    );

    let over_scale = concat!(
        "transaction_id,date,description,amount,account,currency\n",
        "BTXN-SCALE001,2026-11-01,Over scale,0.000000001,Cash on Hand,php\n"
    );
    let (workspace_id, user, batch_id) =
        prepare_batch(&app, "bank-stage-scale", accounts_csv(), over_scale, &["10100"]).await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("over-scale source must fail");
    assert!(
        err.to_string()
            .contains("malformed, quarantined, absent, or unresolved"),
        "{err}"
    );
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_requires_immutable_financial_target_evidence(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_batch(&app, "bank-stage-mutated", accounts_csv(), bank_csv(), &["10100"]).await?;
    db::query!(
        "UPDATE financial_accounts
         SET name = 'Mutated after migration application', updated_at = now()
         WHERE workspace_id = {workspace_id}"
    )
    .statement()
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("mutated target must fail closed");
    assert!(
        err.to_string()
            .contains("no longer matches its immutable migration application evidence"),
        "{err}"
    );
    let item_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(item_count, 0);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_resolves_complementary_scope_evidence_and_rejects_conflicts(
    app: Application,
) -> laravel::Result<()> {
    let complementary = concat!(
        "transaction_id,date,description,amount,account,account_number,currency\n",
        "BTXN-COMP001,2026-11-01,Complementary scope,10.00000001,Cash on Hand,10100,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-complementary-scope",
        two_account_csv(),
        complementary,
        &["10100", "10200"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 1);

    let conflicting = concat!(
        "transaction_id,date,description,amount,account,account_number,currency\n",
        "BTXN-CONF001,2026-11-01,Conflicting scope,10.00000001,Cash on Hand,10200,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-conflicting-scope",
        two_account_csv(),
        conflicting,
        &["10100", "10200"],
    )
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("conflicting scope evidence must fail closed");
    assert!(
        err.to_string()
            .contains("financial-account scope evidence does not identify one applied account"),
        "{err}"
    );
    let item_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(item_count, 0);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_rolls_back_partial_rows_when_any_row_is_malformed(
    app: Application,
) -> laravel::Result<()> {
    let malformed_after_valid = concat!(
        "transaction_id,date,description,amount,account,currency\n",
        "BTXN-VALID001,2026-11-01,Valid row,10.00000001,Cash on Hand,php\n",
        "BTXN-NODESC001,2026-11-02,,10.00000001,Cash on Hand,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-atomic-malformed",
        accounts_csv(),
        malformed_after_valid,
        &["10100"],
    )
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("missing description must fail closed");
    assert!(
        err.to_string().contains("missing required description evidence"),
        "{err}"
    );
    let item_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let link_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id} AND target_type IN ('ingestion_envelope', 'ingestion_item')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'stage_bank_transactions'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(item_count, 0);
    assert_eq!(link_count, 0);
    assert_eq!(operation_count, 0);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_replay_fails_closed_if_target_content_is_mutated(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-replay-mutation",
        accounts_csv(),
        bank_csv(),
        &["10100"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    let item_id = result.outcomes[0].item_id;
    db::query!(
        "UPDATE ingestion_items
         SET amount = amount + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {item_id}"
    )
    .statement()
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("mutated target content must invalidate exact replay");
    assert!(
        err.to_string()
            .contains("no longer matches its immutable target hash evidence"),
        "{err}"
    );
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_succeeds_as_zero_row_operation_when_export_has_no_bank_rows(
    app: Application,
) -> laravel::Result<()> {
    let header_only = "transaction_id,date,description,amount,account,currency\n";
    let (workspace_id, user, batch_id) =
        prepare_batch(&app, "bank-stage-empty", accounts_csv(), header_only, &["10100"]).await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.envelope_count, 0);
    assert_eq!(result.item_count, 0);
    assert_eq!(result.target_link_count, 0);
    assert!(result.outcomes.is_empty());
    let replay = stage(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, result.operation_id);
    assert_eq!(replay.outcomes, result.outcomes);
    Ok(())
}

#[laravel::test]
async fn bank_transaction_staging_rejects_premature_batches(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "bank-stage-premature").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "bank-stage-premature-import",
        fixture_zip(accounts_csv(), bank_csv()),
    )
    .await?;
    let err = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("premature batch must fail");
    assert!(err.to_string().contains("committing status"), "{err}");
    Ok(())
}

#[laravel::test]
async fn reviewer_strong_reference_only_within_batch_duplicates_are_flagged(app: Application) -> laravel::Result<()> {
    let strong_reference_conflicts = concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-STRONG01,2026-11-01,First deposit,10.00000001,QBREF-9X7K2Z,Customer Co,Cash on Hand,php\n",
        "BTXN-STRONG02,2026-11-01,Second deposit,11.00000001,qbref 9x7k2z,Customer Co,Cash on Hand,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-strong-dup",
        accounts_csv(),
        strong_reference_conflicts,
        &["10100"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 2);
    let rows: Vec<(String, Value)> = db::query!(
        "SELECT review_state, duplicate_metadata
         FROM ingestion_items WHERE workspace_id = {workspace_id} ORDER BY external_line_id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(rows.len(), 2);
    for (review_state, metadata) in rows {
        assert_eq!(
            review_state, "needs_review",
            "same strong bank reference across distinct migration rows must require review: {metadata}"
        );
        assert_eq!(metadata["duplicate_detected"], json!(true), "{metadata}");
        assert_eq!(
            metadata["migration"]["batch_strong_reference_object_identity_ids"]
                .as_array()
                .map(Vec::len),
            Some(2),
            "{metadata}"
        );
    }
    Ok(())
}

#[laravel::test]
async fn strong_reference_duplicate_grouping_is_scoped_to_the_financial_account(
    app: Application,
) -> laravel::Result<()> {
    let shared_reference_across_accounts = concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-CASHR01,2026-11-01,Transfer in,10.00000001,QBREF-SHARED-7X,Customer Co,Cash on Hand,php\n",
        "BTXN-SAVER01,2026-11-01,Transfer out,-10.00000001,qbref shared 7x,Customer Co,Savings Account,php\n"
    );
    let (workspace_id, user, batch_id) = prepare_batch(
        &app,
        "bank-stage-strong-scope",
        two_account_csv(),
        shared_reference_across_accounts,
        &["10100", "10200"],
    )
    .await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 2);
    let rows: Vec<(String, String, Value)> = db::query!(
        "SELECT external_line_id, review_state, duplicate_metadata
         FROM ingestion_items WHERE workspace_id = {workspace_id} ORDER BY external_line_id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].2["strong_reference_normalized"],
        rows[1].2["strong_reference_normalized"]
    );
    for (_, review_state, metadata) in rows {
        assert_eq!(review_state, "unreviewed", "{metadata}");
        assert_eq!(metadata["duplicate_detected"], json!(false), "{metadata}");
        assert_eq!(
            metadata["migration"]["batch_strong_reference_object_identity_ids"]
                .as_array()
                .map(Vec::len),
            Some(1),
            "{metadata}"
        );
    }
    Ok(())
}

async fn commit_journal_history(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<JournalHistoryCommitResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationJournalHistoryService::commit(workspace_id, batch_id, user.id as i64).await,
    )
    .await
}

async fn mapping_ids_for_subject_key(
    workspace_id: Uuid,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<Vec<Uuid>> {
    let ids: Vec<Uuid> = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND subject_key = {subject_key}
         ORDER BY root_batch_id, mapping_version, created_at, id"
    )
    .select_as()
    .await?;
    if ids.is_empty() {
        return Err(laravel::Error::msg("mapping missing"));
    }
    Ok(ids)
}

#[laravel::test]
async fn reviewer_journal_history_commit_must_precede_bank_staging_and_exposes_duplicate(
    app: Application,
) -> laravel::Result<()> {
    let accounts = concat!(
        "QuickBooks Accounts Export\n",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n",
        "Sales Revenue - Vatable,40100,revenue,sales,php,,\n"
    );
    let bank = concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-MATCH01,2026-11-01,Matching deposit,12.34000000,QBREF-MATCH01,Customer Co,Cash on Hand,php\n"
    );
    let journal = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,reference,status,reversal_of\n",
        "2026-11-01,Journal,J-MATCH01,Matching deposit,Cash on Hand,12.34000000,,QBREF-MATCH01,posted,\n",
        "2026-11-01,Journal,J-MATCH01,Matching deposit,Sales Revenue - Vatable,,12.34000000,QBREF-MATCH01,posted,\n"
    );
    let (workspace_id, user) = workspace(&app, "bank-stage-order").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "bank-stage-order-import",
        zip_files(vec![
            ("Accounts.csv", accounts.as_bytes().to_vec()),
            ("Bank.csv", bank.as_bytes().to_vec()),
            ("Journal.csv", journal.as_bytes().to_vec()),
        ]),
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_financial_fixture(workspace_id, &user, &["10100"]).await?;
    for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", "40100").await? {
        let target: Option<Uuid> =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '40100'")
                .scalar()
                .await?;
        signoff(
            workspace_id,
            &user,
            mapping,
            "reuse_existing",
            Some("account".to_string()),
            target,
        )
        .await?;
    }
    for currency_mapping in mapping_ids_for_subject_key(workspace_id, "currency", "currency:PHP").await? {
        signoff(workspace_id, &user, currency_mapping, "create_new", None, None).await?;
    }
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let premature = stage(workspace_id, batch_id, &user)
        .await
        .expect_err("staging must fail closed before journal-history commit");
    assert!(
        premature.to_string().contains("successful journal-history commit"),
        "unexpected premature staging error: {premature}"
    );
    let premature_items: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let premature_operations: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'stage_bank_transactions'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(premature_items, 0);
    assert_eq!(premature_operations, 0);

    commit_journal_history(workspace_id, batch_id, &user).await?;
    let result = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(result.item_count, 1);
    let journal_dependency_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_operation_dependencies dependencies
         JOIN migration_operations dependency
           ON dependency.workspace_id = dependencies.workspace_id
          AND dependency.batch_id = dependencies.batch_id
          AND dependency.id = dependencies.depends_on_operation_id
         WHERE dependencies.workspace_id = {workspace_id}
           AND dependencies.batch_id = {batch_id}
           AND dependencies.operation_id = {result.operation_id}
           AND dependency.operation_type = 'commit_journal_history'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(journal_dependency_count, 1);

    let rows: Vec<(String, Value)> = db::query!(
        "SELECT review_state, duplicate_metadata
         FROM ingestion_items WHERE workspace_id = {workspace_id} ORDER BY external_line_id ASC"
    )
    .select_as()
    .await?;
    assert_eq!(rows.len(), 1);
    let (review_state, metadata) = &rows[0];
    assert_eq!(
        review_state, "needs_review",
        "a migration journal committed before staging carries the same strong bank reference: {metadata}"
    );
    assert_eq!(
        metadata["existing_journal_match"]["match_type"],
        json!("duplicate"),
        "{metadata}"
    );
    Ok(())
}

async fn validate_precommit(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<app::migration::verification::VerificationRunResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::validate_pre_commit(workspace_id, batch_id, user.id as i64).await
        },
    )
    .await
}

async fn verify_postcommit(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<app::migration::verification::VerificationRunResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_post_commit(workspace_id, batch_id, user.id as i64).await
        },
    )
    .await
}

#[laravel::test]
async fn postcommit_verification_matches_exact_bank_counts_and_scale8_flow_totals(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_verification_batch(&app, "verify-bank-pass", accounts_csv(), bank_csv(), &["10100"]).await?;
    let staged = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(staged.item_count, 2);
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "passed");
    assert_eq!(verification.batch_status, "verified");
    assert_eq!(verification.critical_count, 0);
    let controls: Vec<VerificationControlRow> = db::query!(
        "SELECT measure, result, expected_value::text, expected_count, actual_count
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'bank_transaction_count'
         ORDER BY measure"
    )
    .select_as()
    .await?;
    assert_eq!(controls.len(), 3);
    for (measure, result, expected_value, expected_count, actual_count) in controls {
        assert_eq!(result, "matched", "{measure}");
        match measure.as_str() {
            "count" => {
                assert_eq!(expected_count, Some(2));
                assert_eq!(actual_count, Some(2));
            }
            "inflow_total" => assert_eq!(expected_value.as_deref(), Some("100.12345678")),
            "outflow_total" => assert_eq!(expected_value.as_deref(), Some("25.00000001")),
            other => panic!("unexpected bank control measure {other}"),
        }
    }
    Ok(())
}

#[laravel::test]
async fn bank_effect_drift_fails_closed_instead_of_becoming_acceptable_difference(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_verification_batch(&app, "verify-bank-diff", accounts_csv(), bank_csv(), &["10100"]).await?;

    let staged = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(staged.item_count, 2);
    let item_id = staged.outcomes[0].item_id;
    let second_item_id = staged.outcomes[1].item_id;
    db::query!(
        "UPDATE ingestion_items SET amount = amount + 0.00000001
         WHERE workspace_id = {workspace_id} AND id IN ({item_id}, {second_item_id})"
    )
    .statement()
    .await?;
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "failed");
    assert_eq!(verification.batch_status, "remediation_required");
    assert!(verification.critical_count > 0);
    let diff_controls: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'bank_transaction_count'
           AND result = 'documented_difference'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(
        diff_controls >= 2,
        "inflow and outflow amount drift must still surface explicitly in aggregate bank controls"
    );
    let exact_lineage_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND reason_code = 'bank_lineage_unresolved'
           AND owner_explanation LIKE '%amount expected exact scale-8%'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(
        exact_lineage_exceptions >= 2,
        "each mutated ingestion item must fail exact object-to-item lineage binding"
    );

    let acceptance = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::accept_documented_difference(VerificationAcceptanceInput {
                workspace_id,
                verification_report_id: verification.verification_report_id,
                actor_user_id: user.id as i64,
                reason: "Exact object-to-item lineage corruption must not be acceptable as a documented difference."
                    .to_string(),
                corrective_fallback_expectation: Some(
                    "Correct through an explicit corrective remediation batch.".to_string(),
                ),
                acceptance_scope: Some(json!({"scope": "entire_exact_report"})),
            })
            .await
        },
    )
    .await;
    assert!(
        acceptance.is_err(),
        "exact lineage corruption produces a failed report, not an acceptable documented-difference report"
    );
    let final_status: String =
        db::query!("SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}")
            .scalar()
            .await?
            .expect("batch status");
    assert_eq!(final_status, "remediation_required");
    Ok(())
}

#[laravel::test]
async fn documented_difference_acceptance_remains_exact_scoped_replayable_and_status_truthful(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_verification_batch(&app, "verify-bank-acceptance", accounts_csv(), bank_csv(), &["10100"]).await?;
    let staged = stage(workspace_id, batch_id, &user).await?;
    assert_eq!(staged.item_count, 2);
    transition_batch(workspace_id, batch_id, "committed").await?;
    transition_batch(workspace_id, batch_id, "verifying").await?;

    let input_snapshot = str::uuid();
    let report_id = str::uuid();
    let inflow_control_id = str::uuid();
    let outflow_control_id = str::uuid();
    let correlation_id = str::uuid();
    let snapshot_hash = dependency_input_sha256(&json!({"acceptance_fixture": "input", "batch_id": batch_id}));
    let report_hash = dependency_input_sha256(&json!({"acceptance_fixture": "report", "batch_id": batch_id}));
    let inflow_control_hash = dependency_input_sha256(&json!({"acceptance_fixture": "inflow-control"}));
    let outflow_control_hash = dependency_input_sha256(&json!({"acceptance_fixture": "outflow-control"}));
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
                 'test', 'test', 'test', {snapshot_hash}, 'system', {correlation_id}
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
                 {report_id}, {workspace_id}, {batch_id}, 'post_commit_verification', 'test', 'test',
                 now(), now(), 'documented_difference', 2, 0,
                 '{{\"fixture\":\"documented bank differences\"}}'::jsonb, {report_hash}, 'system', {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_verification_report_inputs (
                 id, workspace_id, verification_report_id, input_snapshot_id, position
             ) VALUES (gen_random_uuid(), {workspace_id}, {report_id}, {input_snapshot}, 1)"
        )
        .insert()
        .await?;
        for (control_id, measure, control_hash) in [
            (inflow_control_id, "inflow_total", inflow_control_hash),
            (outflow_control_id, "outflow_total", outflow_control_hash),
        ] {
            db::query!(
                tx,
                "INSERT INTO migration_control_totals (
                     id, workspace_id, batch_id, verification_report_id, report_kind,
                     currency_code, accounting_basis, expected_value, actual_value, delta_value,
                     canonical_comparison_sha256, tolerance_policy_json, result,
                     subject_type, subject_key, measure
                 ) VALUES (
                     {control_id}, {workspace_id}, {batch_id}, {report_id}, 'bank_transaction_count',
                     'PHP', 'accrual', 100.00000000, 100.00000001, 0.00000001,
                     {control_hash}, '{{\"policy\":\"zero_tolerance_exact_decimal\",\"scale\":8}}'::jsonb,
                     'documented_difference', 'batch', 'batch', {measure}
                 )"
            )
            .insert()
            .await?;
            db::query!(
                tx,
                "INSERT INTO migration_exceptions (
                     id, workspace_id, batch_id, verification_report_id, control_total_id,
                     severity, reason_code, status, owner_explanation,
                     actor_type, correlation_id
                 ) VALUES (
                     gen_random_uuid(), {workspace_id}, {batch_id}, {report_id}, {control_id},
                     'critical', 'bank_transaction_count_mismatch', 'open',
                     'Acceptance fixture documents an exact bank control difference requiring explicit signoff.',
                     'system', {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
        Ok(())
    })
    .await?;

    let partial_acceptance = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::accept_documented_difference(VerificationAcceptanceInput {
                workspace_id,
                verification_report_id: report_id,
                actor_user_id: user.id as i64,
                reason: "Inflow difference is explicitly documented first.".to_string(),
                corrective_fallback_expectation: Some(
                    "Correct through an explicit corrective remediation batch.".to_string(),
                ),
                acceptance_scope: Some(json!({"control_total_ids": [inflow_control_id]})),
            })
            .await
        },
    )
    .await?;
    assert_eq!(partial_acceptance.batch_status, "verifying");
    assert!(!partial_acceptance.idempotent_replay);
    let open_after_partial: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {report_id}
           AND status IN ('open', 'acknowledged')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_after_partial, 1);

    let acceptance = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::accept_documented_difference(VerificationAcceptanceInput {
                workspace_id,
                verification_report_id: report_id,
                actor_user_id: user.id as i64,
                reason: "All exact documented bank differences are accepted for corrective review.".to_string(),
                corrective_fallback_expectation: Some(
                    "Correct through an explicit corrective remediation batch.".to_string(),
                ),
                acceptance_scope: Some(json!({"scope": "entire_exact_report"})),
            })
            .await
        },
    )
    .await?;
    assert_eq!(acceptance.batch_status, "verified");
    assert!(!acceptance.idempotent_replay);

    let accepted_replay = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::accept_documented_difference(VerificationAcceptanceInput {
                workspace_id,
                verification_report_id: report_id,
                actor_user_id: user.id as i64,
                reason: "All exact documented bank differences are accepted for corrective review.".to_string(),
                corrective_fallback_expectation: Some(
                    "Correct through an explicit corrective remediation batch.".to_string(),
                ),
                acceptance_scope: Some(json!({"scope": "entire_exact_report"})),
            })
            .await
        },
    )
    .await?;
    assert!(accepted_replay.idempotent_replay);
    assert_eq!(accepted_replay.acceptance_id, acceptance.acceptance_id);
    let open_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {report_id}
           AND status IN ('open', 'acknowledged')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_exceptions, 0);
    let final_status: String =
        db::query!("SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}")
            .scalar()
            .await?
            .expect("batch status");
    assert_eq!(final_status, "verified");
    Ok(())
}
