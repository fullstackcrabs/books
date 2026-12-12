use std::io::{Cursor, Write};

use app::migration::dependency_input_sha256;
use app::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use app::migration::reference_data::ReferenceDataApplicationService;
use app::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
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
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

async fn create_user(email: &str) -> User {
    let password = Password::from("ReferenceData!2026");
    create!(User {
        name: "Reference Data Tester",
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

async fn external_test_app() -> laravel::Result<Application> {
    let outside = db::default_connection()?.outside_transaction();
    let database: String = db::query!(outside, "SELECT current_database()")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("current test database missing"))?;
    let base_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1/laravel".into());
    let (prefix, _) = base_url
        .rsplit_once('/')
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL does not name a database"))?;
    let url = format!("{prefix}/{database}");
    Ok(app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DATABASE_URL", url.clone()), ("ADMIN_DATABASE_URL", url)])
        .create())
}

fn party_reference_creation_lock_key(workspace_id: Uuid) -> i64 {
    let mut bytes = b"books.party-reference-creation.v1\0".to_vec();
    bytes.extend_from_slice(workspace_id.as_bytes());
    let digest = Sha256::digest(bytes);
    i64::from_be_bytes(digest[..8].try_into().expect("sha256 digest has eight bytes"))
}

async fn hold_party_reference_creation_lock(
    app: Application,
    workspace_id: Uuid,
) -> laravel::Result<(
    tokio::task::JoinHandle<laravel::Result<()>>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
)> {
    let key = party_reference_creation_lock_key(workspace_id);
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder = tokio::spawn(async move {
        app.scope(async move || {
            let conn = db::default_connection()?.outside_transaction();
            conn.transaction(async move |tx| {
                db::query!(tx, "SELECT pg_advisory_xact_lock({key})")
                    .statement()
                    .await?;
                let _ = locked_tx.send(());
                let _ = release_rx.await;
                Ok(())
            })
            .await
        })
        .await
    });
    Ok((holder, locked_rx, release_tx))
}

async fn wait_for_party_creation_lock_wait(app: &Application) -> laravel::Result<()> {
    app.scope(async move || {
        let conn = db::default_connection()?.outside_transaction();
        for _ in 0..100 {
            let waiting: bool = db::query!(
                conn.clone(),
                "SELECT EXISTS(
                    SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database()
                      AND wait_event_type = 'Lock'
                      AND position('pg_advisory_xact_lock' in query) > 0
                )"
            )
            .scalar()
            .await?
            .unwrap_or(false);
            if waiting {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Err(laravel::Error::msg(
            "timed out waiting for party-creation advisory lock wait",
        ))
    })
    .await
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

fn reference_fixture_zip() -> Vec<u8> {
    zip_files(vec![
        (
            "Accounts.csv",
            concat!(
                "QuickBooks Accounts Export\n",
                "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
                "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Vendors.csv",
            concat!(
                "QuickBooks Vendors Export\n",
                "name,vendor,tax_id,email,phone\n",
                "Supplier Co,Supplier Co,789-012,supplier@example.com,+63-2-555-0199\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "TaxCodes.csv",
            concat!(
                "QuickBooks Tax Codes Export\n",
                "name,code,tax_type,rate,vat_classification,bir_classification,effective_from\n",
                "VAT 12%,VAT12,vat,12,vatable,atc-1,2026-01-01\n"
            )
            .as_bytes()
            .to_vec(),
        ),
        (
            "Classes.csv",
            concat!("QuickBooks Classes Export\n", "name,code\n", "Operations,OPS\n")
                .as_bytes()
                .to_vec(),
        ),
        (
            "Locations.csv",
            concat!("QuickBooks Locations Export\n", "name,code\n", "Manila,MNL\n")
                .as_bytes()
                .to_vec(),
        ),
    ])
}

async fn import_fixture(workspace_id: Uuid, user: &User, key: &str) -> laravel::Result<Uuid> {
    import_bytes(workspace_id, user, key, reference_fixture_zip()).await
}

async fn import_bytes(workspace_id: Uuid, user: &User, key: &str, bytes: Vec<u8>) -> laravel::Result<Uuid> {
    let actor_user_id = user.id as i64;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: "reference-data.zip".to_string(),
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

async fn generate(
    workspace_id: Uuid,
    batch_id: Uuid,
    user_id: i64,
) -> laravel::Result<app::migration::mapping_review::MappingProposalGenerationResult> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        MigrationMappingReviewService::generate_proposals(workspace_id, batch_id, user_id).await
    })
    .await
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
    evidence: Option<Value>,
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
        resolution_reason: Some("reference-data application test approval".to_string()),
        accountant_note: None,
        decision_evidence_json: evidence,
        idempotency_key: format!("reference-signoff-{mapping_id}"),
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

async fn mapping_id_for_dependency(
    workspace_id: Uuid,
    subject_type: &str,
    dependency_key: &str,
    dependency_value: &str,
) -> laravel::Result<Uuid> {
    db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND dependency_input_json ->> {dependency_key} = {dependency_value}
         ORDER BY mapping_version DESC, created_at DESC LIMIT 1"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("mapping missing"))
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
    let snapshot_hash = dependency_input_sha256(&json!({"test": "reference-data-input"}));
    let report_hash = dependency_input_sha256(&json!({"test": "reference-data-report"}));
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

async fn apply_reference_data(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<app::migration::reference_data::ReferenceDataApplicationResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| ReferenceDataApplicationService::apply(workspace_id, batch_id, user.id as i64).await,
    )
    .await
}

async fn approve_reference_fixture(workspace_id: Uuid, user: &User) -> laravel::Result<()> {
    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "10100").await?;
    let (_, _, proposed_account) = mapping_details(workspace_id, account_mapping).await?;
    signoff(
        workspace_id,
        user,
        account_mapping,
        "reuse_existing",
        Some("account".to_string()),
        proposed_account,
        None,
    )
    .await?;

    let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
    signoff(workspace_id, user, vendor_mapping, "create_new", None, None, None).await?;
    let tax_mapping = mapping_id_for_dependency(workspace_id, "tax_code", "code", "vat12").await?;
    signoff(
        workspace_id,
        user,
        tax_mapping,
        "create_new",
        None,
        None,
        Some(json!({"bir_tax_treatment": "BIR VAT treatment reviewed"})),
    )
    .await?;
    let class_mapping = mapping_id_for_dependency(workspace_id, "dimension", "code", "ops").await?;
    signoff(workspace_id, user, class_mapping, "create_new", None, None, None).await?;
    let location_mapping = mapping_id_for_dependency(workspace_id, "dimension", "code", "mnl").await?;
    signoff(workspace_id, user, location_mapping, "create_new", None, None, None).await?;
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "10100").await?;
    signoff(workspace_id, user, financial_mapping, "create_new", None, None, None).await?;
    Ok(())
}

#[laravel::test]
async fn reference_data_application_creates_reuses_links_replays_and_writes_no_journals(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-apply-basic").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-basic-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_reference_fixture(workspace_id, &user).await?;

    let application_path = format!("/w/reference-apply-basic/migration/batches/{batch_id}/reference-data-application");
    let unauthenticated = app.post(&application_path).json(json!({})).await;
    unauthenticated.assert_status(401);
    let viewer = create_user("reference-apply-viewer@example.com").await;
    let member_id = str::uuid();
    let viewer_id = viewer.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {viewer_id}, 'viewer')"
    )
    .insert()
    .await?;
    let forbidden = app.post(&application_path).acting_as(&viewer).json(json!({})).await;
    forbidden.assert_status(403);
    let premature = app.post(&application_path).acting_as(&user).json(json!({})).await;
    premature.assert_status(422);

    advance_to_committing(workspace_id, batch_id).await?;

    let journal_headers_before: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let journal_lines_before: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_lines WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);

    let first_path = application_path.clone();
    let second_path = application_path.clone();
    let first = async { app.post(&first_path).acting_as(&user).json(json!({})).await };
    let second = async { app.post(&second_path).acting_as(&user).json(json!({})).await };
    let (first_response, second_response) = tokio::join!(first, second);
    let mut statuses = [first_response.status(), second_response.status()];
    statuses.sort();
    assert_eq!(statuses, [200, 201], "concurrent application statuses: {statuses:?}");
    let created_response = if first_response.status() == 201 {
        first_response
    } else {
        second_response
    };
    let result: app::migration::reference_data::ReferenceDataApplicationResult =
        serde_json::from_value(created_response.json()["application"].clone()).expect("application response");
    assert!(!result.idempotent_replay);
    assert_eq!(result.created_count, 5);
    assert_eq!(result.reused_existing_count, 1);
    assert_eq!(result.target_link_count, 6);

    let cash_account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("cash ledger account");
    let financial: Option<(Uuid, String, Option<String>, Option<String>)> = db::query!(
        "SELECT id, account_kind, institution_name, account_mask
         FROM financial_accounts WHERE workspace_id = {workspace_id} AND account_id = {cash_account_id}"
    )
    .select_one_as()
    .await?;
    let (financial_id, account_kind, institution, mask) = financial.expect("created financial account");
    assert_eq!(account_kind, "cash");
    assert_eq!(institution.as_deref(), Some("Bank of the Philippine Islands"));
    assert_eq!(mask.as_deref(), Some("8821"));

    let party_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM parties WHERE workspace_id = {workspace_id} AND name = 'Supplier Co'")
            .scalar()
            .await?
            .unwrap_or(0);
    let tax_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM tax_codes WHERE workspace_id = {workspace_id} AND code = 'VAT12'")
            .scalar()
            .await?
            .unwrap_or(0);
    let dimension_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM dimensions WHERE workspace_id = {workspace_id} AND code IN ('OPS', 'MNL')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(party_count, 1);
    assert_eq!(tax_count, 1);
    assert_eq!(dimension_count, 2);

    let ownership_link_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND operation_id = {result.operation_id}
           AND link_kind = 'ownership'
           AND link_role = 'primary'
           AND assertion_state = 'linked'
           AND approved_mapping_decision_id IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(ownership_link_count, 6);
    let exact_source_lineage_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_target_links links
         JOIN migration_objects objects
           ON objects.workspace_id = links.workspace_id
          AND objects.id = links.migration_object_id
          AND objects.object_identity_id = links.object_identity_id
         JOIN migration_object_identities identities
           ON identities.workspace_id = links.workspace_id
          AND identities.id = links.object_identity_id
          AND identities.root_batch_id = {batch_id}
         WHERE links.workspace_id = {workspace_id}
           AND links.operation_id = {result.operation_id}
           AND objects.batch_id = {batch_id}
           AND links.approved_mapping_decision_id IS NOT NULL
           AND links.approved_mapping_dependency_sha256 IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(exact_source_lineage_count, 6);
    let disposition_event_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_object_events
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND event_type = 'disposition_change'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(disposition_event_count, 5);
    let commit_outcome_event_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_object_events
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND event_type = 'commit_outcome'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(commit_outcome_event_count, 5);
    let operation_dependency_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operation_dependencies
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_id = {result.operation_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(operation_dependency_count, 1);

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
    assert_eq!(journal_lines_after, journal_lines_before);

    let replay = apply_reference_data(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.batch_id, result.batch_id);
    assert_eq!(replay.operation_id, result.operation_id);
    assert_eq!(replay.status, result.status);
    assert_eq!(replay.created_count, result.created_count);
    assert_eq!(replay.reused_existing_count, result.reused_existing_count);
    assert_eq!(replay.target_link_count, result.target_link_count);
    assert_eq!(
        serde_json::to_value(&replay.outcomes)?,
        serde_json::to_value(&result.outcomes)?
    );
    assert_eq!(
        financial_id,
        replay
            .outcomes
            .iter()
            .find(|outcome| outcome.target_type == "financial_account")
            .unwrap()
            .target_id
    );
    Ok(())
}

#[laravel::test]
async fn reference_data_application_fails_closed_for_duplicate_active_party_create(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-apply-duplicate").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-duplicate-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "10100").await?;
    let (_, _, proposed_account) = mapping_details(workspace_id, account_mapping).await?;
    signoff(
        workspace_id,
        &user,
        account_mapping,
        "reuse_existing",
        Some("account".to_string()),
        proposed_account,
        None,
    )
    .await?;
    let tax_mapping = mapping_id_for_dependency(workspace_id, "tax_code", "code", "vat12").await?;
    signoff(
        workspace_id,
        &user,
        tax_mapping,
        "create_new",
        None,
        None,
        Some(json!({"bir_tax_treatment": "BIR VAT treatment reviewed"})),
    )
    .await?;
    let class_mapping = mapping_id_for_dependency(workspace_id, "dimension", "code", "ops").await?;
    signoff(workspace_id, &user, class_mapping, "create_new", None, None, None).await?;
    let location_mapping = mapping_id_for_dependency(workspace_id, "dimension", "code", "mnl").await?;
    signoff(workspace_id, &user, location_mapping, "create_new", None, None, None).await?;
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "10100").await?;
    signoff(workspace_id, &user, financial_mapping, "create_new", None, None, None).await?;

    let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
    signoff(workspace_id, &user, vendor_mapping, "create_new", None, None, None).await?;
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email)
         VALUES (gen_random_uuid(), {workspace_id}, 'Supplier Co', 'vendor', '789-012', 'supplier@example.com')"
    )
    .insert()
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let error = apply_reference_data(workspace_id, batch_id, &user)
        .await
        .expect_err("duplicate active party create must fail closed");
    assert!(
        format!("{error:?}")
            .contains("approved create_new party target conflicts with existing active or unique Books reference data"),
        "unexpected error: {error:?}"
    );

    let active_party_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM parties
         WHERE workspace_id = {workspace_id} AND name = 'Supplier Co' AND is_active = true"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(active_party_count, 1);
    let link_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND migration_object_id IN (SELECT id FROM migration_objects WHERE workspace_id = {workspace_id} AND batch_id = {batch_id})"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(link_count, 0);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_child_delta_batch(
    workspace_id: Uuid,
    parent_batch_id: Uuid,
    actor_user_id: i64,
    key: &str,
) -> laravel::Result<Uuid> {
    let batch_id = str::uuid();
    let correlation_id = str::uuid();
    let batch_config = json!({"reference_data_child_batch": key});
    let batch_config_sha256 = dependency_input_sha256(&batch_config);
    let source_snapshot_sha256 = dependency_input_sha256(&json!({"reference_data_child_source": key}));
    let cutoff_date = Date::new(2026, 11, 30).expect("date");
    let window_start = Date::new(2026, 11, 1).expect("date");
    let window_end = Date::new(2026, 11, 30).expect("date");
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, source_system,
             source_product_region, import_lane, migration_mode, cutoff_date,
             operation_scope_type, operation_scope_key, operation_window_start, operation_window_end,
             functional_currency, timezone, status, source_snapshot_sha256,
             batch_config_json, batch_config_sha256, idempotency_key,
             correlation_id, actor_type, actor_user_id
         ) VALUES (
             {batch_id}, {workspace_id}, 'delta_refresh', {parent_batch_id}, {parent_batch_id}, 'quickbooks_online',
             NULL, 'file_export', 'full_history', {cutoff_date},
             'parallel_comparison_period', 'parallel-2026-11', {window_start}, {window_end},
             'PHP', 'Asia/Manila', 'mapping_review', {source_snapshot_sha256},
             {batch_config}, {batch_config_sha256}, {key},
             {correlation_id}, 'user', {actor_user_id}
         )"
    )
    .insert()
    .await?;
    Ok(batch_id)
}

#[allow(clippy::too_many_arguments)]
async fn insert_account_object_version(
    workspace_id: Uuid,
    batch_id: Uuid,
    object_identity_id: Uuid,
    object_version_number: i32,
    supersedes_migration_object_id: Uuid,
    payload: Value,
    actor_user_id: i64,
) -> laravel::Result<Uuid> {
    let payload_sha256 = dependency_input_sha256(&payload);
    let object_dedupe_sha256 = dependency_input_sha256(&json!({
        "object_version_number": object_version_number,
        "payload_sha256": payload_sha256,
        "presence_state": "present",
    }));
    let new_object_id = str::uuid();
    let correlation_id = str::uuid();
    let transition_correlation_id = str::uuid();
    let event_id = str::uuid();
    let event_metadata = json!({"reference_data_test": true});
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_objects (
                 id, workspace_id, batch_id, object_identity_id, object_version_number,
                 supersedes_migration_object_id, presence_state, source_object_type,
                 source_deleted_state, canonical_payload_json, payload_sha256,
                 parse_status, normalization_status, object_dedupe_sha256,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {new_object_id}, {workspace_id}, {batch_id}, {object_identity_id}, {object_version_number},
                 {supersedes_migration_object_id}, 'present', 'account',
                 'not_deleted', {payload}, {payload_sha256},
                 'parsed', 'normalized', {object_dedupe_sha256},
                 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "INSERT INTO migration_object_events (
                 id, workspace_id, object_identity_id, migration_object_id, batch_id,
                 event_type, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {event_id}, {workspace_id}, {object_identity_id}, {new_object_id}, {batch_id},
                 'supersession', 'reference-data child object version', {event_metadata}, 'user', {actor_user_id},
                 {transition_correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            tx,
            "UPDATE migration_object_states
             SET current_migration_object_id = {new_object_id}, correlation_id = {transition_correlation_id},
                 version = version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;
    Ok(new_object_id)
}

async fn account_object_chain(workspace_id: Uuid) -> laravel::Result<(Uuid, Uuid, Value)> {
    let object_identity_id: Uuid = db::query!(
        "SELECT id FROM migration_object_identities
         WHERE workspace_id = {workspace_id} AND source_object_type = 'account'"
    )
    .scalar()
    .await?
    .expect("account object identity");
    let object_id: Uuid = db::query!(
        "SELECT current_migration_object_id FROM migration_object_states
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
    )
    .scalar()
    .await?
    .expect("current account object");
    let payload: Value = db::query!(
        "SELECT canonical_payload_json FROM migration_objects WHERE workspace_id = {workspace_id} AND id = {object_id}"
    )
    .scalar()
    .await?
    .expect("current account payload");
    Ok((object_identity_id, object_id, payload))
}

async fn ownership_link_count_for_batch_objects(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<i64> {
    Ok(db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links links
         JOIN migration_objects objects
           ON objects.workspace_id = links.workspace_id AND objects.id = links.migration_object_id
         WHERE links.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}
           AND links.link_kind = 'ownership'"
    )
    .scalar()
    .await?
    .unwrap_or(0))
}

#[laravel::test]
async fn reference_data_application_carries_forward_nonmaterial_versions_and_reasserts_material_reapproval(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-carry-forward").await;
    let root_batch_id = import_fixture(workspace_id, &user, "reference-carry-root").await?;
    generate(workspace_id, root_batch_id, user.id as i64).await?;
    approve_reference_fixture(workspace_id, &user).await?;
    advance_to_committing(workspace_id, root_batch_id).await?;
    let root_result = apply_reference_data(workspace_id, root_batch_id, &user).await?;
    assert_eq!(root_result.target_link_count, 6);

    let (object_identity_id, root_object_id, root_payload) = account_object_chain(workspace_id).await?;
    let child_batch_id =
        insert_child_delta_batch(workspace_id, root_batch_id, user.id as i64, "reference-carry-child-1").await?;
    let mut nonmaterial_payload = root_payload.clone();
    nonmaterial_payload["fields"]["name"] = json!("  CASH   ON HAND  ");
    let nonmaterial_object_id = insert_account_object_version(
        workspace_id,
        child_batch_id,
        object_identity_id,
        2,
        root_object_id,
        nonmaterial_payload,
        user.id as i64,
    )
    .await?;
    generate(workspace_id, child_batch_id, user.id as i64).await?;
    advance_to_committing(workspace_id, child_batch_id).await?;
    let child_result = apply_reference_data(workspace_id, child_batch_id, &user).await?;
    assert_eq!(child_result.target_link_count, 0);
    assert_eq!(
        ownership_link_count_for_batch_objects(workspace_id, child_batch_id).await?,
        0
    );
    let child_replay = apply_reference_data(workspace_id, child_batch_id, &user).await?;
    assert!(child_replay.idempotent_replay);
    assert_eq!(child_replay.target_link_count, 0);

    let material_child_batch_id =
        insert_child_delta_batch(workspace_id, root_batch_id, user.id as i64, "reference-carry-child-2").await?;
    let mut material_payload = root_payload;
    material_payload["fields"]["name"] = json!("Renamed Cash On Hand");
    material_payload["normalized"]["name"] = json!("Renamed Cash On Hand");
    insert_account_object_version(
        workspace_id,
        material_child_batch_id,
        object_identity_id,
        3,
        nonmaterial_object_id,
        material_payload,
        user.id as i64,
    )
    .await?;
    let refreshed = generate(workspace_id, material_child_batch_id, user.id as i64).await?;
    assert!(refreshed.refreshed_count >= 1);
    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "10100").await?;
    let (mapping_version, _, _) = mapping_details(workspace_id, account_mapping).await?;
    assert_eq!(mapping_version, 3);
    let cash_account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("cash ledger account");
    signoff(
        workspace_id,
        &user,
        account_mapping,
        "reuse_existing",
        Some("account".to_string()),
        Some(cash_account_id),
        None,
    )
    .await?;
    advance_to_committing(workspace_id, material_child_batch_id).await?;
    let material_result = apply_reference_data(workspace_id, material_child_batch_id, &user).await?;
    assert_eq!(material_result.target_link_count, 1);
    let account_outcome = material_result
        .outcomes
        .iter()
        .find(|outcome| outcome.target_type == "account")
        .expect("material account outcome");
    assert_eq!(account_outcome.link_version, 2);
    assert_eq!(account_outcome.target_id, cash_account_id);
    let material_replay = apply_reference_data(workspace_id, material_child_batch_id, &user).await?;
    assert!(material_replay.idempotent_replay);
    assert_eq!(
        serde_json::to_value(&material_replay.outcomes)?,
        serde_json::to_value(&material_result.outcomes)?
    );

    db::query!(
        "UPDATE accounts SET name = 'Mutated Carried Cash Account', updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {cash_account_id}"
    )
    .statement()
    .await?;
    let (_, version_three_object_id, version_three_payload) = account_object_chain(workspace_id).await?;
    let mutation_child_batch_id =
        insert_child_delta_batch(workspace_id, root_batch_id, user.id as i64, "reference-carry-child-3").await?;
    let mut version_four_payload = version_three_payload;
    version_four_payload["fields"]["name"] = json!("  RENAMED   CASH ON HAND  ");
    insert_account_object_version(
        workspace_id,
        mutation_child_batch_id,
        object_identity_id,
        4,
        version_three_object_id,
        version_four_payload,
        user.id as i64,
    )
    .await?;
    generate(workspace_id, mutation_child_batch_id, user.id as i64).await?;
    advance_to_committing(workspace_id, mutation_child_batch_id).await?;
    let error = apply_reference_data(workspace_id, mutation_child_batch_id, &user)
        .await
        .expect_err("mutated carried-forward target must fail closed");
    assert!(
        format!("{error:?}")
            .contains("carried-forward account ownership target no longer matches its immutable target hash evidence"),
        "unexpected error: {error:?}"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn signoff_reuse_mapping(
    workspace_id: Uuid,
    user: &User,
    subject_type: &str,
    dependency_key: &str,
    dependency_value: &str,
    target_type: &str,
    target_id: Uuid,
    evidence: Option<Value>,
) -> laravel::Result<()> {
    let mapping_id = mapping_id_for_dependency(workspace_id, subject_type, dependency_key, dependency_value).await?;
    signoff(
        workspace_id,
        user,
        mapping_id,
        "reuse_existing",
        Some(target_type.to_string()),
        Some(target_id),
        evidence,
    )
    .await
}

#[laravel::test]
async fn reference_data_application_reuses_exact_existing_targets_without_duplicate_active_rows(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-reuse-matrix").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-reuse-import").await?;

    let cash_account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("seeded cash ledger account");
    let party_id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email, phone)
         VALUES ({party_id}, {workspace_id}, 'Supplier Co', 'vendor', '789-012', 'supplier@example.com', '+63-2-555-0199')"
    )
    .insert()
    .await?;
    let tax_code_id = str::uuid();
    db::query!(
        "INSERT INTO tax_codes (
             id, workspace_id, code, name, tax_type, atc_code, rate,
             vat_classification, effective_from, effective_to, is_active
         ) VALUES (
             {tax_code_id}, {workspace_id}, 'VAT12', 'VAT 12%', 'vat', 'atc-1', 12,
             'vatable', '2026-01-01', NULL, TRUE
         )"
    )
    .insert()
    .await?;
    let class_id = str::uuid();
    db::query!(
        "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
         VALUES ({class_id}, {workspace_id}, 'class', 'OPS', 'Operations')"
    )
    .insert()
    .await?;
    let location_id = str::uuid();
    db::query!(
        "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
         VALUES ({location_id}, {workspace_id}, 'location', 'MNL', 'Manila')"
    )
    .insert()
    .await?;
    let financial_id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (
             id, workspace_id, account_id, name, institution_name, account_mask,
             account_kind, currency_code, is_active
         ) VALUES (
             {financial_id}, {workspace_id}, {cash_account_id}, 'Cash on Hand',
             'Bank of the Philippine Islands', '8821', 'cash', 'PHP', TRUE
         )"
    )
    .insert()
    .await?;

    generate(workspace_id, batch_id, user.id as i64).await?;
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "10100").await?;
    let (_, _, proposed_financial_target) = mapping_details(workspace_id, financial_mapping).await?;
    assert_eq!(proposed_financial_target, Some(financial_id));
    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "10100").await?;
    let (_, _, proposed_account_target) = mapping_details(workspace_id, account_mapping).await?;
    assert_eq!(proposed_account_target, Some(cash_account_id));
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "account",
        "account_number",
        "10100",
        "account",
        cash_account_id,
        None,
    )
    .await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "party",
        "name",
        "supplier co",
        "party",
        party_id,
        None,
    )
    .await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "tax_code",
        "code",
        "vat12",
        "tax_code",
        tax_code_id,
        Some(json!({"bir_tax_treatment": "existing BIR VAT treatment reviewed"})),
    )
    .await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "dimension",
        "code",
        "ops",
        "dimension",
        class_id,
        None,
    )
    .await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "dimension",
        "code",
        "mnl",
        "dimension",
        location_id,
        None,
    )
    .await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "financial_account",
        "ledger_account_key",
        "10100",
        "financial_account",
        financial_id,
        None,
    )
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let result = apply_reference_data(workspace_id, batch_id, &user).await?;
    assert_eq!(result.created_count, 0);
    assert_eq!(result.reused_existing_count, 6);
    assert_eq!(result.target_link_count, 6);
    assert!(
        result
            .outcomes
            .iter()
            .all(|outcome| outcome.action == "reused_existing")
    );
    let reused_object_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_object_states
         WHERE workspace_id = {workspace_id} AND disposition = 'reused_existing'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(reused_object_count, 5);

    let active_counts: Vec<i64> = vec![
        db::query!("SELECT COUNT(*)::bigint FROM parties WHERE workspace_id = {workspace_id} AND name = 'Supplier Co' AND is_active = TRUE")
            .scalar()
            .await?
            .unwrap_or(0),
        db::query!("SELECT COUNT(*)::bigint FROM tax_codes WHERE workspace_id = {workspace_id} AND code = 'VAT12' AND is_active = TRUE")
            .scalar()
            .await?
            .unwrap_or(0),
        db::query!("SELECT COUNT(*)::bigint FROM dimensions WHERE workspace_id = {workspace_id} AND code IN ('OPS', 'MNL') AND is_active = TRUE")
            .scalar()
            .await?
            .unwrap_or(0),
        db::query!("SELECT COUNT(*)::bigint FROM financial_accounts WHERE workspace_id = {workspace_id} AND account_id = {cash_account_id} AND is_active = TRUE")
            .scalar()
            .await?
            .unwrap_or(0),
    ];
    assert_eq!(active_counts, vec![1, 1, 2, 1]);

    let replay = apply_reference_data(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(
        serde_json::to_value(&replay.outcomes)?,
        serde_json::to_value(&result.outcomes)?
    );
    Ok(())
}

#[laravel::test]
async fn reference_data_application_fails_closed_when_reuse_target_mutates_after_signoff(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-mutated-reuse").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-mutated-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_reference_fixture(workspace_id, &user).await?;
    db::query!(
        "UPDATE accounts SET name = 'Mutated Cash Account', updated_at = now()
         WHERE workspace_id = {workspace_id} AND account_number = '10100'"
    )
    .statement()
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let error = apply_reference_data(workspace_id, batch_id, &user)
        .await
        .expect_err("mutated reuse target must fail closed");
    assert!(
        format!("{error:?}").contains("no longer matches the immutable signoff target evidence"),
        "unexpected error: {error:?}"
    );
    assert_eq!(ownership_link_count_for_batch_objects(workspace_id, batch_id).await?, 0);
    Ok(())
}

#[laravel::test]
async fn reference_data_application_fails_closed_when_tax_effective_date_mutates_after_reuse_signoff(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-mutated-tax-date").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-mutated-tax-import").await?;
    let tax_code_id = str::uuid();
    db::query!(
        "INSERT INTO tax_codes (
             id, workspace_id, code, name, tax_type, atc_code, rate,
             vat_classification, effective_from, effective_to, is_active
         ) VALUES (
             {tax_code_id}, {workspace_id}, 'VAT12', 'VAT 12%', 'vat', 'atc-1', 12,
             'vatable', '2026-01-01', NULL, TRUE
         )"
    )
    .insert()
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "tax_code",
        "code",
        "vat12",
        "tax_code",
        tax_code_id,
        Some(json!({"bir_tax_treatment": "existing BIR VAT treatment reviewed"})),
    )
    .await?;
    db::query!(
        "UPDATE tax_codes SET effective_from = '2026-02-01', updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {tax_code_id}"
    )
    .statement()
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let error = apply_reference_data(workspace_id, batch_id, &user)
        .await
        .expect_err("mutated tax effective date must fail closed");
    assert!(
        format!("{error:?}").contains("no longer matches the immutable signoff target evidence"),
        "unexpected error: {error:?}"
    );
    assert_eq!(ownership_link_count_for_batch_objects(workspace_id, batch_id).await?, 0);
    Ok(())
}

#[laravel::test]
async fn financial_account_creation_requires_current_resolved_ledger_account_mapping(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-financial-ledger-gate").await;
    let root_batch_id = import_fixture(workspace_id, &user, "reference-financial-gate-root").await?;
    generate(workspace_id, root_batch_id, user.id as i64).await?;
    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "10100").await?;
    let (_, _, proposed_account) = mapping_details(workspace_id, account_mapping).await?;
    signoff(
        workspace_id,
        &user,
        account_mapping,
        "reuse_existing",
        Some("account".to_string()),
        proposed_account,
        None,
    )
    .await?;
    advance_to_committing(workspace_id, root_batch_id).await?;
    let root_result = apply_reference_data(workspace_id, root_batch_id, &user).await?;
    assert_eq!(root_result.target_link_count, 1);

    let (object_identity_id, root_object_id, root_payload) = account_object_chain(workspace_id).await?;
    let child_batch_id = insert_child_delta_batch(
        workspace_id,
        root_batch_id,
        user.id as i64,
        "reference-financial-gate-child",
    )
    .await?;
    let mut child_payload = root_payload;
    child_payload["fields"]["account_type"] = json!("expense");
    child_payload["normalized"]["account_type"] = json!("expense");
    child_payload["fields"]["institution_name"] = json!("Changed Institution");
    child_payload["normalized"]["institution_name"] = json!("Changed Institution");
    insert_account_object_version(
        workspace_id,
        child_batch_id,
        object_identity_id,
        2,
        root_object_id,
        child_payload,
        user.id as i64,
    )
    .await?;
    let refreshed = generate(workspace_id, child_batch_id, user.id as i64).await?;
    assert!(refreshed.refreshed_count >= 2);
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "10100").await?;
    signoff(workspace_id, &user, financial_mapping, "create_new", None, None, None).await?;
    advance_to_committing(workspace_id, child_batch_id).await?;

    let error = apply_reference_data(workspace_id, child_batch_id, &user)
        .await
        .expect_err("financial creation must fail while its ledger-account mapping is stale");
    assert!(
        format!("{error:?}").contains(
            "financial-account creation requires a current approved ledger-account mapping resolved in the same application"
        ),
        "unexpected error: {error:?}"
    );
    let financial_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM financial_accounts WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(financial_count, 0);
    assert_eq!(
        ownership_link_count_for_batch_objects(workspace_id, child_batch_id).await?,
        0
    );
    Ok(())
}

#[laravel::test]
async fn tax_creation_uses_cutoff_date_as_explicit_signoff_evidence_when_source_date_is_absent(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-tax-cutoff").await;
    let bytes = zip_files(vec![(
        "TaxCodes.csv",
        concat!(
            "QuickBooks Tax Codes Export\n",
            "name,code,tax_type,rate,vat_classification,bir_classification\n",
            "VAT 12%,VAT12,vat,12,vatable,atc-1\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "reference-tax-cutoff-import", bytes).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let tax_mapping = mapping_id_for_dependency(workspace_id, "tax_code", "code", "vat12").await?;
    signoff(
        workspace_id,
        &user,
        tax_mapping,
        "create_new",
        None,
        None,
        Some(json!({"bir_tax_treatment": "BIR VAT treatment reviewed"})),
    )
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;
    let result = apply_reference_data(workspace_id, batch_id, &user).await?;
    assert_eq!(result.created_count, 1);

    let signed_effective_from: String = db::query!(
        "SELECT target_diff_json->'source_attributes'->>'effective_from'
         FROM migration_mapping_decisions
         WHERE workspace_id = {workspace_id}
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("signed tax effective_from evidence");
    assert_eq!(signed_effective_from, "2026-11-30");
    let row_effective_from: String =
        db::query!("SELECT effective_from::text FROM tax_codes WHERE workspace_id = {workspace_id} AND code = 'VAT12'")
            .scalar()
            .await?
            .expect("created tax effective_from");
    assert_eq!(row_effective_from, "2026-11-30");
    Ok(())
}

#[laravel::test]
async fn reference_data_application_fails_closed_when_financial_ledger_account_is_deactivated_after_signoff(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "reference-mutated-financial-ledger").await;
    let batch_id = import_fixture(workspace_id, &user, "reference-mutated-financial-import").await?;
    let cash_account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("seeded cash ledger account");
    let financial_id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (
             id, workspace_id, account_id, name, institution_name, account_mask,
             account_kind, currency_code, is_active
         ) VALUES (
             {financial_id}, {workspace_id}, {cash_account_id}, 'Cash on Hand',
             'Bank of the Philippine Islands', '8821', 'cash', 'PHP', TRUE
         )"
    )
    .insert()
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    signoff_reuse_mapping(
        workspace_id,
        &user,
        "financial_account",
        "ledger_account_key",
        "10100",
        "financial_account",
        financial_id,
        None,
    )
    .await?;
    db::query!(
        "UPDATE accounts SET is_active = FALSE, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {cash_account_id}"
    )
    .statement()
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let error = apply_reference_data(workspace_id, batch_id, &user)
        .await
        .expect_err("deactivated financial ledger account must fail closed");
    assert!(
        format!("{error:?}").contains("no longer matches the immutable signoff target evidence"),
        "unexpected error: {error:?}"
    );
    assert_eq!(ownership_link_count_for_batch_objects(workspace_id, batch_id).await?, 0);
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_duplicate_active_party_create_signoff_fails_closed(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "probe-party-collision-signoff").await;
    let batch_id = import_fixture(workspace_id, &user, "probe-party-collision-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email)
         VALUES (gen_random_uuid(), {workspace_id}, 'Supplier Co', 'vendor', '789-012', 'supplier@example.com')"
    )
    .insert()
    .await?;

    let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
    let outcome = signoff(workspace_id, &user, vendor_mapping, "create_new", None, None, None).await;

    assert!(
        outcome.is_err(),
        "create_new party signoff unexpectedly succeeded despite an exact active duplicate: {outcome:?}"
    );
    Ok(())
}

#[laravel::test]
async fn create_party_signoff_fails_closed_for_canonical_tax_id_duplicate(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "party-tax-collision-signoff").await;
    let batch_id = import_fixture(workspace_id, &user, "party-tax-collision-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id)
         VALUES (gen_random_uuid(), {workspace_id}, 'Different Supplier Co', 'vendor', ' 789-012  ')"
    )
    .insert()
    .await?;

    let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
    let error = signoff(workspace_id, &user, vendor_mapping, "create_new", None, None, None)
        .await
        .expect_err("canonical active tax-id duplicate must fail closed");
    assert!(
        format!("{error:?}").contains("duplicate active party target evidence"),
        "unexpected error: {error:?}"
    );
    Ok(())
}

#[laravel::test]
async fn create_party_signoff_allows_duplicate_in_a_different_party_type(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "party-type-collision-signoff").await;
    let batch_id = import_fixture(workspace_id, &user, "party-type-collision-import").await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id)
         VALUES (gen_random_uuid(), {workspace_id}, 'Supplier Co', 'customer', '789-012')"
    )
    .insert()
    .await?;

    let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
    signoff(workspace_id, &user, vendor_mapping, "create_new", None, None, None).await?;
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_case_canonical_ledger_account_reuse_applies_financial_create(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "probe-fa-case-reuse").await;
    let ledger_account_id = str::uuid();
    db::query!(
        "INSERT INTO accounts (
             id, workspace_id, account_number, name, account_type, subtype,
             normal_balance, currency_code, is_system, is_active
         ) VALUES (
             {ledger_account_id}, {workspace_id}, 'X100', 'Case Target Cash', 'asset', 'cash',
             'debit', 'PHP', FALSE, TRUE
         )"
    )
    .insert()
    .await?;
    let bytes = zip_files(vec![(
        "Accounts.csv",
        concat!(
            "QuickBooks Accounts Export\n",
            "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
            "Case Target Cash,x100,asset,cash,php,Test Bank,4321\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "probe-fa-case-import", bytes).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    let account_mapping = mapping_id_for_dependency(workspace_id, "account", "account_number", "x100").await?;
    signoff(
        workspace_id,
        &user,
        account_mapping,
        "reuse_existing",
        Some("account".to_string()),
        Some(ledger_account_id),
        None,
    )
    .await?;
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "x100").await?;
    signoff(workspace_id, &user, financial_mapping, "create_new", None, None, None).await?;
    advance_to_committing(workspace_id, batch_id).await?;

    let outcome = apply_reference_data(workspace_id, batch_id, &user).await;
    assert!(
        outcome.is_ok(),
        "canonically matching ledger account reuse should satisfy financial-account creation: {outcome:?}"
    );
    Ok(())
}

#[laravel::test]
async fn reviewer_probe_case_canonical_financial_unique_key_signoff_fails_closed_independent(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "probe-fa-case-collision").await;
    let ledger_account_id = str::uuid();
    let bytes = zip_files(vec![(
        "Accounts.csv",
        concat!(
            "QuickBooks Accounts Export\n",
            "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
            "Case Target Cash,x100,asset,cash,php,Test Bank,4321\n"
        )
        .as_bytes()
        .to_vec(),
    )]);
    let batch_id = import_bytes(workspace_id, &user, "probe-fa-case-collision-import", bytes).await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    db::query!(
        "INSERT INTO accounts (
             id, workspace_id, account_number, name, account_type, subtype,
             normal_balance, currency_code, is_system, is_active
         ) VALUES (
             {ledger_account_id}, {workspace_id}, 'X100', 'Case Target Cash', 'asset', 'cash',
             'debit', 'PHP', FALSE, TRUE
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO financial_accounts (
             id, workspace_id, account_id, name, institution_name, account_mask,
             account_kind, currency_code, is_active
         ) VALUES (
             gen_random_uuid(), {workspace_id}, {ledger_account_id}, 'Existing Cash',
             'Existing Bank', '1111', 'cash', 'PHP', TRUE
         )"
    )
    .insert()
    .await?;
    let financial_mapping =
        mapping_id_for_dependency(workspace_id, "financial_account", "ledger_account_key", "x100").await?;
    let outcome = signoff(workspace_id, &user, financial_mapping, "create_new", None, None, None).await;
    assert!(
        outcome.is_err(),
        "create_new financial-account signoff unexpectedly succeeded despite a canonical ledger-key unique collision: {outcome:?}"
    );
    Ok(())
}

#[laravel::test]
async fn ordinary_party_creation_waits_for_reference_creation_lock(_app: Application) -> laravel::Result<()> {
    let external_app = external_test_app().await?;
    let fixture_app = external_app.clone();
    let slug = format!("party-lock-{}", str::uuid().simple());
    let (slug, workspace_id, user) = external_app
        .scope(async move || {
            let (workspace_id, user) = workspace(&fixture_app, &slug).await;
            Ok::<(String, Uuid, User), laravel::Error>((slug, workspace_id, user))
        })
        .await?;
    let (holder, locked_rx, release_tx) =
        hold_party_reference_creation_lock(external_app.clone(), workspace_id).await?;
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("party-creation lock signal missing"))?;

    let request_app = external_app.clone();
    let request_slug = slug.clone();
    let creation = tokio::spawn(async move {
        let app_for_request = request_app.clone();
        request_app
            .scope(async move || {
                app_for_request
                    .post(format!("/w/{request_slug}/parties"))
                    .acting_as(&user)
                    .json(json!({
                        "name": "Ordinary Party",
                        "party_type": "customer",
                        "tax_id": "ordinary-tax",
                    }))
                    .await
            })
            .await
    });
    wait_for_party_creation_lock_wait(&external_app).await?;
    let _ = release_tx.send(());
    let response = creation.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
    holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;
    response.assert_status(201);
    Ok(())
}

#[laravel::test]
async fn reference_data_party_application_waits_for_reference_creation_lock(_app: Application) -> laravel::Result<()> {
    let external_app = external_test_app().await?;
    let fixture_app = external_app.clone();
    let slug = format!("migration-party-lock-{}", str::uuid().simple());
    let (workspace_id, batch_id, user) = external_app
        .scope(async move || {
            let (workspace_id, user) = workspace(&fixture_app, &slug).await;
            let bytes = zip_files(vec![(
                "Vendors.csv",
                concat!(
                    "QuickBooks Vendors Export\n",
                    "name,vendor,tax_id,email,phone\n",
                    "Supplier Co,Supplier Co,789-012,supplier@example.com,+63-2-555-0199\n"
                )
                .as_bytes()
                .to_vec(),
            )]);
            let batch_id = import_bytes(workspace_id, &user, "migration-party-lock-import", bytes).await?;
            generate(workspace_id, batch_id, user.id as i64).await?;
            let vendor_mapping = mapping_id_for_dependency(workspace_id, "party", "name", "supplier co").await?;
            signoff(workspace_id, &user, vendor_mapping, "create_new", None, None, None).await?;
            advance_to_committing(workspace_id, batch_id).await?;
            Ok::<(Uuid, Uuid, User), laravel::Error>((workspace_id, batch_id, user))
        })
        .await?;
    let (holder, locked_rx, release_tx) =
        hold_party_reference_creation_lock(external_app.clone(), workspace_id).await?;
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("party-creation lock signal missing"))?;

    let apply_app = external_app.clone();
    let apply_user = user;
    let application = tokio::spawn(async move {
        apply_app
            .scope(async move || apply_reference_data(workspace_id, batch_id, &apply_user).await)
            .await
    });
    wait_for_party_creation_lock_wait(&external_app).await?;
    let _ = release_tx.send(());
    let result = application
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;
    assert_eq!(result.created_count, 1);
    assert_eq!(result.target_link_count, 1);
    Ok(())
}

async fn insert_legacy_account_mapping(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<(Uuid, Uuid)> {
    let root_batch_id: Uuid = db::query!(
        "SELECT root_batch_id FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}"
    )
    .scalar()
    .await?
    .expect("migration batch root");
    let object: Option<(Uuid, Uuid)> = db::query!(
        "SELECT id, object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND source_object_type = 'account'
         ORDER BY object_version_number DESC, created_at DESC LIMIT 1"
    )
    .select_one_as()
    .await?;
    let (migration_object_id, object_identity_id) = object.expect("imported account object");
    let target_account_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .expect("preset reuse target account");
    let dependency = json!({
        "account_number": "10100",
        "currency": "php",
        "name": "cash on hand",
        "presence_state": "present",
        "subtype": "cash",
        "type": "asset",
    });
    let dependency_hash = dependency_input_sha256(&dependency);
    let source_display_metadata = json!({
        "migration_object_id": migration_object_id,
        "object_identity_id": object_identity_id,
        "object_type": "account",
        "presence_state": "present",
        "proposed_target_attributes": {
            "account_number": "10100",
            "account_type": "asset",
            "currency_code": "PHP",
            "name": "Cash on Hand",
            "subtype": "cash",
        },
    });
    let evidence_metadata = json!({
        "proposal_version": "mapping-review-v1",
        "collision_candidates": [],
        "duplicate_subject_keys": [],
    });
    let mapping_id = str::uuid();
    let state_id = str::uuid();
    let correlation_id = str::uuid();
    let actor_user_id = user.id as i64;
    let subject_key = object_identity_id.to_string();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, source_display_metadata, dependency_input_json, dependency_input_sha256,
             proposed_target_type, proposed_target_id, decision_action, status, confidence_basis_points,
             evidence_metadata, resolution_reason, mapping_version, supersedes_mapping_id,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {mapping_id}, {workspace_id}, {root_batch_id}, {batch_id}, 'account', {subject_key},
             {object_identity_id}, {source_display_metadata}, {dependency}, {dependency_hash},
             'account', {target_account_id}, 'reuse_existing', 'proposed', 8000,
             {evidence_metadata}, 'legacy pre-correction proposal evidence', 1, NULL,
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO migration_mapping_states (
             id, workspace_id, root_batch_id, subject_type, subject_key, current_mapping_id, status,
             current_dependency_input_sha256, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {state_id}, {workspace_id}, {root_batch_id}, 'account', {subject_key}, {mapping_id}, 'proposed',
             {dependency_hash}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok((mapping_id, target_account_id))
}

#[laravel::test]
async fn generation_refreshes_stale_proposal_evidence_without_dependency_change(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "mapping-evidence-refresh").await;
    let batch_id = import_fixture(workspace_id, &user, "mapping-evidence-refresh-import").await?;
    let (legacy_mapping_id, _) = insert_legacy_account_mapping(workspace_id, batch_id, &user).await?;

    let first = generate(workspace_id, batch_id, user.id as i64).await?;
    assert_eq!(first.refreshed_count, 1);
    assert_eq!(first.review_version, "mapping-review-v2");

    let versions: Vec<(i32, String, Value)> = db::query!(
        "SELECT mapping_version, dependency_input_sha256, evidence_metadata
         FROM migration_mappings
         WHERE workspace_id = {workspace_id} AND subject_type = 'account'
         ORDER BY mapping_version ASC"
    )
    .select_as()
    .await?;
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].0, 1);
    assert_eq!(versions[1].0, 2);
    assert_eq!(versions[0].1, versions[1].1);
    assert_eq!(versions[0].2["proposal_version"].as_str(), Some("mapping-review-v1"));
    assert_eq!(versions[1].2["proposal_version"].as_str(), Some("mapping-review-v2"));
    let v2_candidates = versions[1].2["collision_candidates"]
        .as_array()
        .expect("v2 collision candidates");
    assert!(!v2_candidates.is_empty());
    assert!(
        v2_candidates
            .iter()
            .all(|candidate| candidate["exact_unique_key_conflict"].is_boolean())
    );

    let stale_signoff = signoff(
        workspace_id,
        &user,
        legacy_mapping_id,
        "reuse_existing",
        Some("account".to_string()),
        None,
        None,
    )
    .await;
    assert!(
        stale_signoff.is_err(),
        "signoff intent for the superseded legacy version must fail closed"
    );

    let second = generate(workspace_id, batch_id, user.id as i64).await?;
    assert_eq!(second.refreshed_count, 0);
    assert!(second.idempotent_replay);
    Ok(())
}

#[laravel::test]
async fn evidence_refresh_preserves_exact_approved_version_chain_for_application(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "mapping-approved-evidence-refresh").await;
    let batch_id = import_fixture(workspace_id, &user, "mapping-approved-evidence-import").await?;
    let (legacy_mapping_id, target_account_id) = insert_legacy_account_mapping(workspace_id, batch_id, &user).await?;

    signoff(
        workspace_id,
        &user,
        legacy_mapping_id,
        "reuse_existing",
        Some("account".to_string()),
        Some(target_account_id),
        None,
    )
    .await?;

    let refreshed = generate(workspace_id, batch_id, user.id as i64).await?;
    assert_eq!(refreshed.refreshed_count, 1);
    let state: (String, i32, String) = db::query!(
        "SELECT state.status, current.mapping_version, current.status
         FROM migration_mapping_states state
         JOIN migration_mappings current
           ON current.workspace_id = state.workspace_id AND current.id = state.current_mapping_id
         WHERE state.workspace_id = {workspace_id} AND state.subject_type = 'account'"
    )
    .select_one_as()
    .await?
    .expect("account mapping state");
    assert_eq!(state.0, "approved");
    assert_eq!(state.1, 3);
    assert_ne!(state.2, "approved");

    let listed = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::list_mappings(workspace_id, batch_id, 100, 0).await,
    )
    .await?;
    let account = listed["mappings"]
        .as_array()
        .expect("mapping list")
        .iter()
        .find(|mapping| mapping["subject_type"].as_str() == Some("account"))
        .expect("account mapping projection");
    assert_eq!(account["status"].as_str(), Some("approved"));
    assert_eq!(account["mapping_version"].as_i64(), Some(3));
    let decisions = account["decisions"].as_array().expect("chain decision history");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision_type"].as_str(), Some("reuse_existing"));
    assert_eq!(
        decisions[0]["target_diff_json"]["action"].as_str(),
        Some("reuse_existing")
    );

    advance_to_committing(workspace_id, batch_id).await?;
    let result = apply_reference_data(workspace_id, batch_id, &user).await?;
    assert_eq!(result.reused_existing_count, 1);
    assert_eq!(result.target_link_count, 1);

    let link: Option<(i32, Uuid)> = db::query!(
        "SELECT approved_mapping_version, approved_mapping_decision_id
         FROM migration_target_links
         WHERE workspace_id = {workspace_id} AND target_type = 'account'"
    )
    .select_one_as()
    .await?;
    let (approved_version, approved_decision_id) = link.expect("account ownership link");
    assert_eq!(approved_version, 2);
    let decision_version: i32 = db::query!(
        "SELECT mapping_version FROM migration_mapping_decisions
         WHERE workspace_id = {workspace_id} AND id = {approved_decision_id}"
    )
    .scalar()
    .await?
    .expect("approval decision version");
    assert_eq!(decision_version, 2);
    Ok(())
}
