use std::collections::BTreeSet;
use std::io::{Cursor, Write};
use std::str::FromStr;

use app::accounting::period_close::PeriodCloseService;
use app::migration::dependency_input_sha256;
use app::migration::journal_history::{JournalHistoryCommitResult, MigrationJournalHistoryService};
use app::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use app::migration::reference_data::ReferenceDataApplicationService;
use app::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
use app::migration::verification::MigrationVerificationService;
use app::models::{User, WorkspaceRole};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

#[path = "support/external_database.rs"]
mod external_database;

async fn create_user(email: &str) -> User {
    let password = Password::from("JournalHistory!2026");
    create!(User {
        name: "Journal History Tester",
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

async fn external_journal_history_app() -> laravel::Result<(Application, String)> {
    external_database::migrated_app("journal_history_external").await
}

async fn cleanup_external_journal_history_database(database: String) -> laravel::Result<()> {
    external_database::drop_database(database).await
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
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n",
        "Sales Revenue - Vatable,40100,revenue,sales,php,,\n"
    )
}

fn reference_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("Accounts.csv", accounts_csv().as_bytes().to_vec()),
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
    ]
}

fn fixture_zip(journal_csv: Option<&str>, opening_csv: Option<&str>) -> Vec<u8> {
    let mut files = reference_files();
    if let Some(csv) = journal_csv {
        files.push(("Journal.csv", csv.as_bytes().to_vec()));
    }
    if let Some(csv) = opening_csv {
        files.push(("Opening Balance.csv", csv.as_bytes().to_vec()));
    }
    zip_files(files)
}

fn balanced_journal_csv() -> &'static str {
    concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
        "2026-11-01,Journal,T-1,Opening,Cash on Hand,100.12345678,,Supplier Co,VAT12,Operations,Manila,posted,\n",
        "2026-11-01,Journal,T-1,Opening,Sales Revenue - Vatable,,100.12345678,,,,,posted,\n"
    )
}

fn reversal_and_voided_csv() -> &'static str {
    concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
        "2026-11-01,Journal,T-1,Alpha,Cash on Hand,100,,Supplier Co,VAT12,Operations,Manila,posted,\n",
        "2026-11-01,Journal,T-1,Beta,Sales Revenue - Vatable,,100,,,,,posted,\n",
        "2026-11-02,Journal,T-1R,Alpha,Cash on Hand,,100,Supplier Co,VAT12,Operations,Manila,reversal,T-1\n",
        "2026-11-02,Journal,T-1R,Beta,Sales Revenue - Vatable,100,,,,,,reversal,T-1\n",
        "2026-11-03,Journal,T-V,Void debit,Cash on Hand,25,,,,,,voided,\n",
        "2026-11-03,Journal,T-V,Void credit,Sales Revenue - Vatable,,25,,,,,voided,\n"
    )
}

fn opening_csv() -> &'static str {
    concat!(
        "account,debit,credit\n",
        "Cash on Hand,50.00000001,\n",
        "Sales Revenue - Vatable,,50.00000001\n"
    )
}

async fn import_bytes(
    workspace_id: Uuid,
    user: &User,
    key: &str,
    bytes: Vec<u8>,
    migration_mode: &str,
) -> laravel::Result<Uuid> {
    let actor_user_id = user.id as i64;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: "journal-history.zip".to_string(),
        content_type: Some("application/zip".to_string()),
        bytes,
        idempotency_key: key.to_string(),
        migration_mode: migration_mode.to_string(),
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
        resolution_reason: Some("journal-history test approval".to_string()),
        accountant_note: None,
        decision_evidence_json: evidence,
        idempotency_key: format!("journal-signoff-{mapping_id}"),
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
        return Err(laravel::Error::msg("mapping missing"));
    }
    Ok(ids)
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

async fn approve_common_mappings(workspace_id: Uuid, user: &User) -> laravel::Result<()> {
    for account_number in ["10100", "40100"] {
        for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", account_number).await? {
            let (_, _, proposed_target) = mapping_details(workspace_id, mapping).await?;
            signoff(
                workspace_id,
                user,
                mapping,
                "reuse_existing",
                Some("account".to_string()),
                proposed_target,
                None,
            )
            .await?;
        }
    }
    for vendor_mapping in mapping_ids_for_dependency(workspace_id, "party", "name", "supplier co").await? {
        signoff(workspace_id, user, vendor_mapping, "create_new", None, None, None).await?;
    }
    for tax_mapping in mapping_ids_for_dependency(workspace_id, "tax_code", "code", "vat12").await? {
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
    }
    for code in ["ops", "mnl"] {
        for mapping in mapping_ids_for_dependency(workspace_id, "dimension", "code", code).await? {
            signoff(workspace_id, user, mapping, "create_new", None, None, None).await?;
        }
    }
    for financial_mapping in
        mapping_ids_for_dependency(workspace_id, "financial_account", "ledger_account_key", "10100").await?
    {
        signoff(workspace_id, user, financial_mapping, "create_new", None, None, None).await?;
    }
    for currency_mapping in mapping_ids_for_subject_key(workspace_id, "currency", "currency:PHP").await? {
        signoff(workspace_id, user, currency_mapping, "create_new", None, None, None).await?;
    }
    Ok(())
}

async fn approve_opening_policy(workspace_id: Uuid, user: &User, mode: &str) -> laravel::Result<()> {
    let subject_key = format!("opening_balance_policy:{mode}:2026-11-30");
    let mapping = mapping_ids_for_subject_key(workspace_id, "opening_balance_policy", &subject_key)
        .await?
        .into_iter()
        .next()
        .expect("opening policy mapping");
    signoff(
        workspace_id,
        user,
        mapping,
        "create_new",
        None,
        None,
        Some(json!({
            "opening_balance_date_basis": "adjudicated migration cutoff",
            "opening_balance_equity_treatment": "source export supplies the complete balancing equity side",
            "period_lock_policy": "never bypass existing Books period locks",
        })),
    )
    .await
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
    let snapshot_hash = dependency_input_sha256(&json!({"test": "journal-history-input"}));
    let report_hash = dependency_input_sha256(&json!({"test": "journal-history-report"}));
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

async fn commit(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<JournalHistoryCommitResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationJournalHistoryService::commit(workspace_id, batch_id, user.id as i64).await,
    )
    .await
}

async fn prepare_full_history_batch(app: &Application, slug: &str, csv: &str) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        fixture_zip(Some(csv), None),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    Ok((workspace_id, user, batch_id))
}

#[laravel::test]
async fn journal_history_commit_posts_exact_scale8_import_and_replays_exactly(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-basic", balanced_journal_csv()).await?;
    let path = format!("/w/journal-basic/migration/batches/{batch_id}/journal-history-commit");
    let unauthenticated = app.post(&path).json(json!({})).await;
    unauthenticated.assert_status(401);
    let viewer = create_user("journal-basic-viewer@example.com").await;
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
    let outsider = create_user("journal-basic-outsider@example.com").await;
    let cross_tenant = app.post(&path).acting_as(&outsider).json(json!({})).await;
    cross_tenant.assert_status(403);

    let first_path = path.clone();
    let second_path = path.clone();
    let first = async { app.post(&first_path).acting_as(&user).json(json!({})).await };
    let second = async { app.post(&second_path).acting_as(&user).json(json!({})).await };
    let (first_response, second_response) = tokio::join!(first, second);
    let mut statuses = [first_response.status(), second_response.status()];
    statuses.sort();
    assert_eq!(statuses, [200, 201], "concurrent commit statuses: {statuses:?}");
    let created_response = if first_response.status() == 201 {
        first_response
    } else {
        second_response
    };
    let result: JournalHistoryCommitResult =
        serde_json::from_value(created_response.json()["commit"].clone()).expect("commit response");
    assert!(!result.idempotent_replay);
    assert_eq!(result.journal_count, 1);
    assert_eq!(result.posted_count, 1);
    assert_eq!(result.voided_count, 0);
    assert_eq!(result.line_count, 2);
    assert_eq!(result.outcomes.len(), 1);
    assert_eq!(result.outcomes[0].group_key, "T-1");
    assert!(result.target_link_count >= 9);

    let header: Option<(Uuid, String, String, String, Option<String>)> = db::query!(
        "SELECT id, status, source, currency_code, reference
         FROM journal_headers WHERE workspace_id = {workspace_id}"
    )
    .select_one_as()
    .await?;
    let (journal_id, status, source, currency, reference) = header.expect("migration journal");
    assert_eq!(status, "posted");
    assert_eq!(source, "import");
    assert_eq!(currency, "PHP");
    assert_eq!(reference.as_deref(), Some("T-1"));
    assert_eq!(journal_id, result.outcomes[0].journal_header_id);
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

    let mut amounts: Vec<(String, String)> = db::query!(
        "SELECT debit::text, credit::text
         FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {journal_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    amounts.sort();
    assert_eq!(
        amounts,
        vec![
            ("0.00000000".to_string(), "100.12345678".to_string()),
            ("100.12345678".to_string(), "0.00000000".to_string()),
        ]
    );

    let ownership_headers: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND link_kind = 'ownership' AND target_type = 'journal_header'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let ownership_lines: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND link_kind = 'ownership' AND target_type = 'journal_line'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let usage_links: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND link_kind = 'usage'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(ownership_headers, 1);
    assert_eq!(ownership_lines, 2);
    assert!(usage_links >= 2);

    let second = app.post(&path).acting_as(&user).json(json!({})).await;
    second.assert_status(200);
    let replay: JournalHistoryCommitResult =
        serde_json::from_value(second.json()["commit"].clone()).expect("replay response");
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, result.operation_id);
    assert_eq!(replay.outcomes, result.outcomes);
    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'commit_journal_history'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(journal_count, 1);
    assert_eq!(operation_count, 1);
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_fails_closed_for_unbalanced_source_without_partial_writes(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit\n",
        "2026-11-01,Journal,T-BAD,Bad debit,Cash on Hand,10,\n",
        "2026-11-01,Journal,T-BAD,Bad credit,Sales Revenue - Vatable,,9\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-unbalanced", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("unbalanced source must fail closed");
    assert!(err.to_string().contains("malformed") || err.to_string().contains("quarantined"));
    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'commit_journal_history'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(journal_count, 0);
    assert_eq!(operation_count, 0);
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_preserves_explicit_reversal_and_voided_states(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-reversal", reversal_and_voided_csv()).await?;
    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 3);
    assert_eq!(result.reversal_count, 1);
    assert_eq!(result.voided_count, 1);

    #[derive(db::FromRow)]
    struct HeaderState {
        id: Uuid,
        status: String,
        source: String,
        reverses_journal_id: Option<Uuid>,
        reversed_by_journal_id: Option<Uuid>,
    }
    async fn header_by_reference(workspace_id: Uuid, reference: &str) -> laravel::Result<HeaderState> {
        db::query!(
            "SELECT id, status, source, reverses_journal_id, reversed_by_journal_id
             FROM journal_headers
             WHERE workspace_id = {workspace_id} AND reference = {reference}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("journal header missing"))
    }
    let original = header_by_reference(workspace_id, "T-1").await?;
    let reversal = header_by_reference(workspace_id, "T-1R").await?;
    let voided = header_by_reference(workspace_id, "T-V").await?;
    assert_eq!(original.status, "posted");
    assert_eq!(reversal.status, "posted");
    assert_eq!(voided.status, "void");
    assert_eq!(original.source, "import");
    assert_eq!(reversal.source, "import");
    assert_eq!(voided.source, "import");
    assert_eq!(reversal.reverses_journal_id, Some(original.id));
    assert_eq!(original.reversed_by_journal_id, Some(reversal.id));

    let reversal_evidence_links: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND link_kind = 'evidence'
           AND target_type = 'journal_header'
           AND link_role = 'reversed_journal'
           AND journal_header_id = {original.id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(reversal_evidence_links, 2);
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_never_bypasses_period_locks(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-period", balanced_journal_csv()).await?;
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            PeriodCloseService::close_period(workspace_id, Date::new(2026, 11, 1).expect("date"), user.id as i64).await
        },
    )
    .await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("closed period must reject migration posting");
    assert!(err.to_string().contains("period-lock"));
    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(journal_count, 0);
    Ok(())
}

#[laravel::test]
async fn opening_balance_commit_uses_approved_policy_cutoff_and_replays(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-opening").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-opening-import",
        fixture_zip(None, Some(opening_csv())),
        "opening_balance_only",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_only").await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    assert_eq!(result.outcomes[0].group_key, "opening-balances");
    assert!(result.outcomes[0].opening_balance);
    assert_eq!(result.outcomes[0].entry_date, "2026-11-30");
    let amounts: Vec<(String, String)> = db::query!(
        "SELECT debit::text, credit::text
         FROM journal_lines
         WHERE workspace_id = {workspace_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    assert_eq!(
        amounts,
        vec![
            ("50.00000001".to_string(), "0.00000000".to_string()),
            ("0.00000000".to_string(), "50.00000001".to_string()),
        ]
    );
    let replay = commit(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.outcomes, result.outcomes);
    Ok(())
}

#[laravel::test]
async fn journal_history_provenance_is_import_sourced_linked_and_posted_rows_are_immutable(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-provenance", balanced_journal_csv()).await?;
    let result = commit(workspace_id, batch_id, &user).await?;
    let outcome = &result.outcomes[0];
    assert_eq!(outcome.object_identity_ids.len(), 2);
    assert_eq!(outcome.migration_object_ids.len(), 2);
    let committed_objects: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_object_states states
         JOIN migration_object_identities identities
           ON identities.workspace_id = states.workspace_id
          AND identities.id = states.object_identity_id
         WHERE states.workspace_id = {workspace_id}
           AND identities.root_batch_id = {batch_id}
           AND states.disposition = 'committed'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(committed_objects >= 2);
    let outcome_events: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_object_events
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND event_type = 'commit_outcome'
           AND reason = 'journal-history commit'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(outcome_events, 2);

    let line_id = outcome.journal_line_ids[0];
    let tamper =
        db::query!("UPDATE journal_lines SET debit = debit + 1 WHERE workspace_id = {workspace_id} AND id = {line_id}")
            .update()
            .await;
    assert!(tamper.is_err(), "posted migration journal lines must remain immutable");
    Ok(())
}

async fn assert_no_commit_effects(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<()> {
    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'commit_journal_history'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(journal_count, 0);
    assert_eq!(operation_count, 0);
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_rejects_over_scale_amounts_without_writes(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit\n",
        "2026-11-01,Journal,T-SCALE,Scale debit,Cash on Hand,1.000000001,\n",
        "2026-11-01,Journal,T-SCALE,Scale credit,Sales Revenue - Vatable,,1.000000001\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-scale", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("over-scale source amount must fail closed");
    assert!(
        err.to_string().contains("scale-8") || err.to_string().contains("malformed or quarantined"),
        "unexpected error: {err}"
    );
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_unvalidated_home_amount_basis(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,home_debit,home_credit,currency,exchange_rate\n",
        "2026-11-01,Journal,T-HOME,Home debit,Cash on Hand,10,,20,,USD,2\n",
        "2026-11-01,Journal,T-HOME,Home credit,Sales Revenue - Vatable,,10,,20,USD,2\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-home", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("source home amounts must not be silently ignored");
    assert!(err.to_string().contains("home/functional amount"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_conflicting_grouping_key_evidence(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,journal_number,memo,account,debit,credit\n",
        "2026-11-01,Journal,T-CONFLICT,J-CONFLICT,Debit,Cash on Hand,10,\n",
        "2026-11-01,Journal,T-CONFLICT,J-CONFLICT,Credit,Sales Revenue - Vatable,,10\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-grouping", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("conflicting grouping keys must fail closed");
    assert!(err.to_string().contains("conflicting transaction/grouping key"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_reversal_dated_before_original(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,status,reversal_of\n",
        "2026-11-01,Journal,T-ORDER,Alpha,Cash on Hand,100,,posted,\n",
        "2026-11-01,Journal,T-ORDER,Beta,Sales Revenue - Vatable,,100,posted,\n",
        "2026-10-31,Journal,T-ORDER-R,Alpha,Cash on Hand,,100,reversal,T-ORDER\n",
        "2026-10-31,Journal,T-ORDER-R,Beta,Sales Revenue - Vatable,100,,reversal,T-ORDER\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-reversal-order", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("reversal dated before original must fail closed");
    assert!(err.to_string().contains("dated before"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn opening_plus_archive_posts_opening_and_marks_journal_detail_lossy_without_posting_it(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-archive").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-archive-import",
        fixture_zip(Some(balanced_journal_csv()), Some(opening_csv())),
        "opening_balance_plus_archive",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_plus_archive").await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    assert_eq!(result.archived_journal_object_count, 2);
    assert!(result.outcomes[0].opening_balance);
    let journal_reference_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id} AND reference = 'T-1'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(journal_reference_count, 0);
    let archived_states: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_object_states states
         JOIN migration_object_identities identities
           ON identities.workspace_id = states.workspace_id
          AND identities.id = states.object_identity_id
         WHERE states.workspace_id = {workspace_id}
           AND identities.root_batch_id = {batch_id}
           AND identities.source_object_type = 'journal_entry'
           AND states.disposition = 'lossy_journal_only'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(archived_states, 2);
    let replay = commit(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.outcomes, result.outcomes);
    assert_eq!(replay.operation_id, result.operation_id);

    transition_batch(workspace_id, batch_id, "committed").await?;
    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "passed");
    let summary: Value = db::query!(
        "SELECT summary_json FROM migration_verification_reports
         WHERE workspace_id = {workspace_id} AND id = {verification.verification_report_id}"
    )
    .scalar()
    .await?
    .expect("post-commit verification summary");
    assert_eq!(
        summary["unmigrated_objects"],
        json!([{"source_object_type": "journal_entry", "reason": "lossy_journal_only", "count": 2}])
    );
    Ok(())
}

#[laravel::test]
async fn full_history_rejects_separate_opening_objects_instead_of_silently_ignoring_them(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-full-opening").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-full-opening-import",
        fixture_zip(Some(balanced_journal_csv()), Some(opening_csv())),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("separate opening objects in full history must fail closed");
    assert!(err.to_string().contains("opening-balance source objects"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_reference_target_mutation_since_application(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-mutated-target", balanced_journal_csv()).await?;
    db::query!(
        "UPDATE accounts SET name = 'Mutated Cash Name'
         WHERE workspace_id = {workspace_id} AND account_number = '10100'"
    )
    .update()
    .await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("mutated reference target must fail closed");
    assert!(err.to_string().contains("immutable migration target hash"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_posts_explicit_foreign_currency_rate_exactly(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,currency,exchange_rate\n",
        "2026-11-01,Journal,T-USD,USD debit,Cash on Hand,10.12345678,,USD,2\n",
        "2026-11-01,Journal,T-USD,USD credit,Sales Revenue - Vatable,,10.12345678,USD,2\n"
    );
    let (workspace_id, user) = workspace(&app, "journal-foreign").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-foreign-import",
        fixture_zip(Some(csv), None),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    let usd_mapping = mapping_ids_for_subject_key(workspace_id, "currency", "currency:USD")
        .await?
        .into_iter()
        .next()
        .expect("USD currency mapping");
    signoff(
        workspace_id,
        &user,
        usd_mapping,
        "create_new",
        None,
        None,
        Some(json!({
            "rate_source": "explicit source transaction rate",
            "source_amount_basis": "transaction currency debit and credit amounts",
            "home_amount_basis": "Books derives functional amounts through the existing journal service",
            "rounding_policy": "scale-8 rounding; FX residual absorbs into the largest shorter-side line, with exact amount ties ordered ascending by account number, account UUID, foreign debit, foreign credit, party UUID, tax-code UUID, dimension UUID, and description (None before Some for optional values); migration canonicalizes source lines before posting by canonical location identity, source member, source sheet, and positional-independent row-content hash",
        })),
    )
    .await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    let mut amounts: Vec<(String, String, String, String, String)> = db::query!(
        "SELECT debit::text, credit::text, foreign_debit::text, foreign_credit::text, exchange_rate::text
         FROM journal_lines
         WHERE workspace_id = {workspace_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    amounts.sort();
    assert_eq!(
        amounts,
        vec![
            (
                "0.00000000".to_string(),
                "20.24691356".to_string(),
                "0.00000000".to_string(),
                "10.12345678".to_string(),
                "2.00000000".to_string(),
            ),
            (
                "20.24691356".to_string(),
                "0.00000000".to_string(),
                "10.12345678".to_string(),
                "0.00000000".to_string(),
                "2.00000000".to_string(),
            ),
        ]
    );

    transition_batch(workspace_id, batch_id, "committed").await?;
    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "passed");
    let currency_controls: Vec<(String, String)> = db::query!(
        "SELECT expected_value::text, result
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'trial_balance'
           AND currency_code = 'USD'
         ORDER BY subject_key"
    )
    .select_as()
    .await?;
    assert_eq!(
        currency_controls.len(),
        2,
        "foreign-currency account controls: {currency_controls:?}"
    );
    assert!(
        currency_controls.iter().all(|(_, result)| result == "matched"),
        "foreign-currency controls must match exactly: {currency_controls:?}"
    );
    let mut expected_values = currency_controls
        .iter()
        .map(|(expected, _)| Decimal::from_str(expected).expect("foreign control decimal"))
        .collect::<Vec<_>>();
    expected_values.sort();
    assert_eq!(
        expected_values,
        vec![
            Decimal::from_str("-10.12345678").expect("credit-normal foreign net"),
            Decimal::from_str("10.12345678").expect("debit-normal foreign net"),
        ]
    );
    let fx_control: Vec<(String, String, String)> = db::query!(
        "SELECT expected_value::text, actual_value::text, result
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'journal_count'
           AND measure = 'exchange_rate'
           AND currency_code = 'USD'"
    )
    .select_as()
    .await?;
    assert_eq!(fx_control.len(), 1, "journal FX controls: {fx_control:?}");
    assert_eq!(fx_control[0].2, "matched");
    assert_eq!(
        Decimal::from_str(&fx_control[0].0).expect("expected FX decimal"),
        Decimal::from_str("2.00000000").expect("source FX rate")
    );
    assert_eq!(
        Decimal::from_str(&fx_control[0].1).expect("actual FX decimal"),
        Decimal::from_str("2.00000000").expect("committed FX rate")
    );
    Ok(())
}

#[laravel::test]
async fn journal_history_import_source_provenance_cannot_be_rewritten(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-source-immutable", balanced_journal_csv()).await?;
    let result = commit(workspace_id, batch_id, &user).await?;
    let journal_id = result.outcomes[0].journal_header_id;
    let rewrite = db::query!(
        "UPDATE journal_headers SET source = 'manual' WHERE workspace_id = {workspace_id} AND id = {journal_id}"
    )
    .update()
    .await;
    assert!(rewrite.is_err(), "journal import source provenance must be immutable");
    Ok(())
}

fn foreign_rounding_accounts_csv() -> &'static str {
    concat!(
        "QuickBooks Accounts Export\n",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n",
        "Cash in Bank,10200,asset,bank,php,,\n",
        "Sales Revenue - Vatable,40100,revenue,sales,php,,\n"
    )
}

fn foreign_rounding_opening_csv() -> &'static str {
    concat!(
        "account,debit,credit,currency,exchange_rate\n",
        "Cash on Hand,0.00000001,,USD,1.4\n",
        "Cash in Bank,0.00000001,,USD,1.4\n",
        "Sales Revenue - Vatable,,0.00000002,USD,1.4\n"
    )
}

fn foreign_rounding_fixture_zip(journal_csv: Option<&str>) -> Vec<u8> {
    let mut files = reference_files();
    files[0].1 = foreign_rounding_accounts_csv().as_bytes().to_vec();
    if let Some(csv) = journal_csv {
        files.push(("Journal.csv", csv.as_bytes().to_vec()));
    }
    files.push((
        "Opening Balance.csv",
        foreign_rounding_opening_csv().as_bytes().to_vec(),
    ));
    zip_files(files)
}

async fn approve_cash_in_bank_mapping(workspace_id: Uuid, user: &User) -> laravel::Result<()> {
    for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", "10200").await? {
        let (_, _, proposed_target) = mapping_details(workspace_id, mapping).await?;
        signoff(
            workspace_id,
            user,
            mapping,
            "reuse_existing",
            Some("account".to_string()),
            proposed_target,
            None,
        )
        .await?;
    }
    Ok(())
}

async fn approve_explicit_usd_currency(workspace_id: Uuid, user: &User) -> laravel::Result<()> {
    let usd_mapping = mapping_ids_for_subject_key(workspace_id, "currency", "currency:USD")
        .await?
        .into_iter()
        .next()
        .expect("USD currency mapping");
    signoff(
        workspace_id,
        user,
        usd_mapping,
        "create_new",
        None,
        None,
        Some(json!({
            "rate_source": "explicit source opening-balance rate",
            "source_amount_basis": "transaction currency debit and credit amounts",
            "home_amount_basis": "Books derives functional amounts through the existing journal service",
            "rounding_policy": "scale-8 rounding; FX residual absorbs into the largest shorter-side line, with exact amount ties ordered ascending by account number, account UUID, foreign debit, foreign credit, party UUID, tax-code UUID, dimension UUID, and description (None before Some for optional values); migration canonicalizes source lines before posting by canonical location identity, source member, source sheet, and positional-independent row-content hash",
        })),
    )
    .await
}

type ForeignLineAmounts = Vec<(String, String, String, String, String, String, String)>;

async fn foreign_opening_amounts_for_mode(
    app: &Application,
    slug: &str,
    mode: &str,
    journal_csv: Option<&str>,
) -> laravel::Result<ForeignLineAmounts> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        foreign_rounding_fixture_zip(journal_csv),
        mode,
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_cash_in_bank_mapping(workspace_id, &user).await?;
    approve_explicit_usd_currency(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, mode).await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    let journal_id = result
        .outcomes
        .iter()
        .find(|outcome| outcome.opening_balance)
        .expect("opening-balance journal outcome")
        .journal_header_id;
    let amounts: ForeignLineAmounts = db::query!(
        "SELECT accounts.account_number, journal_lines.debit::text, journal_lines.credit::text, journal_lines.foreign_debit::text, journal_lines.foreign_credit::text, journal_lines.currency_code, journal_lines.exchange_rate::text
         FROM journal_lines
         JOIN accounts ON accounts.id = journal_lines.account_id
         WHERE journal_lines.workspace_id = {workspace_id} AND journal_header_id = {journal_id}
         ORDER BY accounts.account_number ASC"
    )
    .select_as()
    .await?;
    Ok(amounts)
}

async fn manual_foreign_opening_amounts(app: &Application) -> laravel::Result<ForeignLineAmounts> {
    let (workspace_id, user) = workspace(app, "manual-opening-fx-compare").await;
    let actor_user_id = user.id as i64;
    let accounts: Vec<OperationalWriteAccountRow> = db::query!(
        "SELECT id, account_number FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number IN ('10100', '10200', '40100')"
    )
    .select_as()
    .await?;
    let account_id = |number: &str| {
        accounts
            .iter()
            .find(|row| row.account_number == number)
            .unwrap_or_else(|| panic!("account {number} missing"))
            .id
    };
    let zero = laravel::numeric::Decimal::from(0_i64);
    let small: laravel::numeric::Decimal = "0.00000001".parse().expect("exact small debit");
    let small_credit: laravel::numeric::Decimal = "0.00000002".parse().expect("exact small credit");
    let rate: laravel::numeric::Decimal = "1.4".parse().expect("exact rate");
    let input = app::accounting::journal::CreateJournalInput {
        entry_date: Date::new(2026, 11, 30).expect("date"),
        transaction_type: app::accounting::journal::TransactionKind::Journal,
        description: "Manual foreign-currency opening comparison".to_string(),
        reference: Some("MANUAL-FX-OPENING".to_string()),
        currency_code: "USD".to_string(),
        exchange_rate: Some(rate),
        party_id: None,
        idempotency_key: Some("manual-opening-fx-compare".to_string()),
        lines: vec![
            app::accounting::journal::JournalLineInput {
                account_id: account_id("10100"),
                description: None,
                debit: small.clone(),
                credit: zero.clone(),
                party_id: None,
                tax_code_id: None,
                dimension_id: None,
            },
            app::accounting::journal::JournalLineInput {
                account_id: account_id("10200"),
                description: None,
                debit: small,
                credit: zero.clone(),
                party_id: None,
                tax_code_id: None,
                dimension_id: None,
            },
            app::accounting::journal::JournalLineInput {
                account_id: account_id("40100"),
                description: None,
                debit: zero,
                credit: small_credit,
                party_id: None,
                tax_code_id: None,
                dimension_id: None,
            },
        ],
    };
    let created = with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            app::accounting::journal::JournalService::create_journal(workspace_id, "PHP", actor_user_id, input, true)
                .await
        },
    )
    .await?;
    let amounts: ForeignLineAmounts = db::query!(
        "SELECT accounts.account_number, journal_lines.debit::text, journal_lines.credit::text, journal_lines.foreign_debit::text, journal_lines.foreign_credit::text, journal_lines.currency_code, journal_lines.exchange_rate::text
         FROM journal_lines
         JOIN accounts ON accounts.id = journal_lines.account_id
         WHERE journal_lines.workspace_id = {workspace_id} AND journal_header_id = {created.header.id}
         ORDER BY accounts.account_number ASC"
    )
    .select_as()
    .await?;
    Ok(amounts)
}

#[laravel::test]
async fn opening_balance_commit_preserves_foreign_currency_exactly_and_matches_manual_journal(
    app: Application,
) -> laravel::Result<()> {
    let opening_only = foreign_opening_amounts_for_mode(&app, "opening-fx-only", "opening_balance_only", None).await?;
    let plus_archive = foreign_opening_amounts_for_mode(
        &app,
        "opening-fx-plus-archive",
        "opening_balance_plus_archive",
        Some(balanced_journal_csv()),
    )
    .await?;
    let manual = manual_foreign_opening_amounts(&app).await?;

    assert_eq!(
        opening_only, manual,
        "opening_balance_only reinterpreted manual journal conversion"
    );
    assert_eq!(
        plus_archive, manual,
        "opening_balance_plus_archive reinterpreted manual journal conversion"
    );
    assert_eq!(manual.len(), 3);
    assert!(
        manual
            .iter()
            .all(|(_, _, _, _, _, currency, rate)| currency == "USD" && rate == "1.40000000"),
        "manual comparison did not preserve exact currency and rate: {manual:?}"
    );
    assert_eq!(manual[0].0, "10100");
    assert_eq!(manual[1].0, "10200");
    assert_eq!(manual[2].0, "40100");
    assert_eq!(manual[0].3, "0.00000001");
    assert_eq!(manual[1].3, "0.00000001");
    assert_eq!(manual[2].4, "0.00000002");
    assert_eq!(manual[0].1, "0.00000002");
    assert_eq!(manual[1].1, "0.00000001");
    assert_eq!(manual[2].2, "0.00000003");
    Ok(())
}

fn location_order_fixture_zip(reverse_locations: bool) -> Vec<u8> {
    let mut files = reference_files();
    files[4].1 = concat!(
        "QuickBooks Locations Export\n",
        "name,code\n",
        "Manila,MNL\n",
        "Cebu,CEB\n"
    )
    .as_bytes()
    .to_vec();
    let opening_csv = if reverse_locations {
        concat!(
            "account,debit,credit,currency,exchange_rate,location\n",
            "Cash on Hand,0.00000001,,USD,1.4,Cebu\n",
            "Cash on Hand,0.00000001,,USD,1.4,Manila\n",
            "Sales Revenue - Vatable,,0.00000002,USD,1.4,\n"
        )
    } else {
        concat!(
            "account,debit,credit,currency,exchange_rate,location\n",
            "Cash on Hand,0.00000001,,USD,1.4,Manila\n",
            "Cash on Hand,0.00000001,,USD,1.4,Cebu\n",
            "Sales Revenue - Vatable,,0.00000002,USD,1.4,\n"
        )
    };
    files.push(("Opening Balance.csv", opening_csv.as_bytes().to_vec()));
    zip_files(files)
}

async fn approve_dimension_code(workspace_id: Uuid, user: &User, code: &str) -> laravel::Result<()> {
    for mapping in mapping_ids_for_dependency(workspace_id, "dimension", "code", code).await? {
        signoff(workspace_id, user, mapping, "create_new", None, None, None).await?;
    }
    Ok(())
}

async fn fx_location_amounts(
    app: &Application,
    slug: &str,
    reverse_locations: bool,
) -> laravel::Result<Vec<(String, String)>> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        location_order_fixture_zip(reverse_locations),
        "opening_balance_only",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_dimension_code(workspace_id, &user, "ceb").await?;
    approve_explicit_usd_currency(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_only").await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    let journal_id = result
        .outcomes
        .iter()
        .find(|outcome| outcome.opening_balance)
        .expect("opening-balance journal outcome")
        .journal_header_id;
    let amounts: Vec<(String, String)> = db::query!(
        "SELECT dimensions.code, journal_lines.debit::text
         FROM journal_lines
         JOIN dimensions ON dimensions.id = journal_lines.location_dimension_id
         WHERE journal_lines.workspace_id = {workspace_id}
           AND journal_lines.journal_header_id = {journal_id}
         ORDER BY dimensions.code"
    )
    .select_as()
    .await?;
    Ok(amounts)
}

#[laravel::test]
async fn opening_balance_fx_residual_is_order_invariant_across_locations(app: Application) -> laravel::Result<()> {
    let forward = fx_location_amounts(&app, "opening-fx-location-forward", false).await?;
    let reversed = fx_location_amounts(&app, "opening-fx-location-reversed", true).await?;
    assert_eq!(
        forward, reversed,
        "migration canonical ordering must make location-dimensional FX residual allocation order-invariant"
    );
    assert_eq!(
        forward,
        vec![
            ("CEB".to_string(), "0.00000001".to_string()),
            ("MNL".to_string(), "0.00000002".to_string()),
        ],
        "unexpected deterministic canonical residual allocation: {forward:?}"
    );
    Ok(())
}

#[laravel::test]
async fn opening_balance_commit_rejects_contradictory_currency_evidence(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "account,debit,credit,currency,exchange_rate\n",
        "Cash on Hand,10,,USD,2\n",
        "Sales Revenue - Vatable,,20,PHP,1\n"
    );
    let (workspace_id, user) = workspace(&app, "opening-fx-conflict").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "opening-fx-conflict-import",
        fixture_zip(None, Some(csv)),
        "opening_balance_only",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_explicit_usd_currency(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_only").await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("contradictory opening-balance currencies must fail closed");
    assert!(
        err.to_string().contains("conflicting currency evidence"),
        "unexpected error: {err}"
    );
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn opening_balance_commit_rejects_duplicate_account_grains(app: Application) -> laravel::Result<()> {
    let duplicate_opening = concat!(
        "account,debit,credit\n",
        "Cash on Hand,25,\n",
        "Cash on Hand,25,\n",
        "Sales Revenue - Vatable,,50\n"
    );
    let (workspace_id, user) = workspace(&app, "journal-opening-dupe").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-opening-dupe-import",
        fixture_zip(None, Some(duplicate_opening)),
        "opening_balance_only",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_only").await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("duplicate opening grains must fail closed");
    assert!(err.to_string().contains("duplicate account/dimension grains"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_makes_parallel_migration_trial_roots_mutually_exclusive(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-trial-exclusion").await;
    let minimal_accounts = concat!(
        "QuickBooks Accounts Export
",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask
",
        "Cash on Hand,10100,asset,cash,php,,
",
        "Sales Revenue - Vatable,40100,revenue,sales,php,,
"
    );
    let minimal_journal = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,status
",
        "2026-11-01,Journal,T-1,Opening,Cash on Hand,100,,posted
",
        "2026-11-01,Journal,T-1,Opening,Sales Revenue - Vatable,,100,posted
"
    );
    let minimal_zip = zip_files(vec![
        ("Accounts.csv", minimal_accounts.as_bytes().to_vec()),
        ("Journal.csv", minimal_journal.as_bytes().to_vec()),
    ]);
    let first_batch = import_bytes(
        workspace_id,
        &user,
        "journal-trial-first-import",
        minimal_zip.clone(),
        "full_history",
    )
    .await?;
    let second_batch = import_bytes(
        workspace_id,
        &user,
        "journal-trial-second-import",
        minimal_zip,
        "full_history",
    )
    .await?;
    for batch_id in [first_batch, second_batch] {
        generate(workspace_id, batch_id, user.id as i64).await?;
    }
    for account_number in ["10100", "40100"] {
        for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", account_number).await? {
            let (_, _, proposed_target) = mapping_details(workspace_id, mapping).await?;
            signoff(
                workspace_id,
                &user,
                mapping,
                "reuse_existing",
                Some("account".to_string()),
                proposed_target,
                None,
            )
            .await?;
        }
    }
    for mapping in mapping_ids_for_subject_key(workspace_id, "currency", "currency:PHP").await? {
        signoff(workspace_id, &user, mapping, "create_new", None, None, None).await?;
    }
    for batch_id in [first_batch, second_batch] {
        advance_to_committing(workspace_id, batch_id).await?;
        apply_reference_data(workspace_id, batch_id, &user).await?;
    }

    commit(workspace_id, first_batch, &user).await?;
    let err = commit(workspace_id, second_batch, &user)
        .await
        .expect_err("a second migration trial root must not duplicate committed journal history");
    assert!(err.to_string().contains("mutually exclusive"));

    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::BIGINT FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(journal_count, 1);
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_rejects_batches_before_committing_status(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-premature").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-premature-import",
        fixture_zip(Some(balanced_journal_csv()), None),
        "full_history",
    )
    .await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("premature journal-history commit must fail closed");
    assert!(err.to_string().contains("committing status"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_orders_reversals_after_sources_regardless_of_group_key_sort(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
        "2026-11-01,Journal,Z-SRC,Alpha,Cash on Hand,10,,Supplier Co,VAT12,Operations,Manila,posted,\n",
        "2026-11-01,Journal,Z-SRC,Beta,Sales Revenue - Vatable,,10,,,,,posted,\n",
        "2026-11-02,Journal,A-REV,Alpha,Cash on Hand,,10,Supplier Co,VAT12,Operations,Manila,reversal,Z-SRC\n",
        "2026-11-02,Journal,A-REV,Beta,Sales Revenue - Vatable,10,,,,,,reversal,Z-SRC\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-reversal-order", csv).await?;
    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.reversal_count, 1);
    let original_outcome = result
        .outcomes
        .iter()
        .find(|outcome| outcome.group_key == "Z-SRC")
        .expect("original outcome");
    let reversal_outcome = result
        .outcomes
        .iter()
        .find(|outcome| outcome.group_key == "A-REV")
        .expect("reversal outcome");
    assert_eq!(
        reversal_outcome.reverses_journal_id,
        Some(original_outcome.journal_header_id)
    );
    Ok(())
}

#[laravel::test]
async fn journal_history_commit_rejects_reversal_that_is_not_exact_scale8_inverse(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,status,reversal_of\n",
        "2026-11-01,Journal,T-BADREV,Alpha,Cash on Hand,100,,posted,\n",
        "2026-11-01,Journal,T-BADREV,Beta,Sales Revenue - Vatable,,100,posted,\n",
        "2026-11-02,Journal,T-BADREV-R,Alpha,Cash on Hand,,99.99999999,reversal,T-BADREV\n",
        "2026-11-02,Journal,T-BADREV-R,Beta,Sales Revenue - Vatable,99.99999999,,reversal,T-BADREV\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-bad-reversal", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("non-inverse reversal must fail closed");
    assert!(err.to_string().contains("exact scale-8 inverse"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_mixed_strong_and_reference_only_grouping_evidence(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,reference,memo,account,debit,credit\n",
        "2026-11-01,Journal,T-MIX,,Debit,Cash on Hand,10,\n",
        "2026-11-01,Journal,,T-MIX,Credit,Sales Revenue - Vatable,,10\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-mixed-grouping", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("mixed grouping evidence must fail closed");
    let message = err.to_string();
    assert!(
        message.contains("mixes strong transaction identity") || message.contains("malformed or quarantined"),
        "unexpected error: {message}"
    );
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_reversed_claim_without_reversing_journal(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,account,debit,credit,reversed\n",
        "2026-11-01,Journal,T-MISSING-REV,Cash on Hand,10,,true\n",
        "2026-11-01,Journal,T-MISSING-REV,Sales Revenue - Vatable,,10,true\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-missing-reversal", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("unresolved reversed state must fail closed");
    assert!(err.to_string().contains("without an explicit reversing journal group"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_reversed_denial_with_reversing_journal(
    app: Application,
) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,account,debit,credit,reversal_of,reversed\n",
        "2026-11-01,Journal,T-DENY,Cash on Hand,10,,,false\n",
        "2026-11-01,Journal,T-DENY,Sales Revenue - Vatable,,10,,false\n",
        "2026-11-02,Journal,T-DENY-R,Cash on Hand,,10,T-DENY,\n",
        "2026-11-02,Journal,T-DENY-R,Sales Revenue - Vatable,10,,T-DENY,\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-reversed-denial", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("contradictory reversed denial must fail closed");
    assert!(err.to_string().contains("explicitly denies reversed state"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_cross_row_voided_state_conflicts(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,account,debit,credit,voided\n",
        "2026-11-01,Journal,T-VOID-CONFLICT,Cash on Hand,10,,true\n",
        "2026-11-01,Journal,T-VOID-CONFLICT,Sales Revenue - Vatable,,10,false\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-voided-conflict", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("conflicting voided evidence must fail closed");
    assert!(err.to_string().contains("conflicting voided-state evidence"));
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[laravel::test]
async fn journal_history_commit_rejects_mixed_strong_identity_field_evidence(app: Application) -> laravel::Result<()> {
    let csv = concat!(
        "date,transaction_type,transaction_id,journal_number,account,debit,credit\n",
        "2026-11-01,Journal,T-ALIAS,,Cash on Hand,10,\n",
        "2026-11-01,Journal,T-ALIAS,,Sales Revenue - Vatable,,10\n",
        "2026-11-01,Journal,,T-ALIAS,Cash on Hand,20,\n",
        "2026-11-01,Journal,,T-ALIAS,Sales Revenue - Vatable,,20\n"
    );
    let (workspace_id, user, batch_id) = prepare_full_history_batch(&app, "journal-aliased-grouping", csv).await?;
    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("mixed strong identity fields must fail closed");
    let message = err.to_string();
    assert!(
        message.contains("different strong transaction identity fields")
            || message.contains("malformed or quarantined"),
        "unexpected error: {message}"
    );
    assert_no_commit_effects(workspace_id, batch_id).await
}

#[derive(db::FromRow)]
struct OperationalWriteAccountRow {
    id: Uuid,
    account_number: String,
}

async fn transition_authority_mode(
    workspace_id: Uuid,
    actor_user_id: i64,
    next_interaction_mode: &str,
    next_write_policy: Option<&str>,
) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct AuthorityStateRow {
        id: Uuid,
        current_authoritative_system: String,
        migration_interaction_mode: String,
        parallel_run_write_policy: Option<String>,
        comparison_epoch: i64,
    }

    let state: AuthorityStateRow = db::query!(
        "SELECT id, current_authoritative_system, migration_interaction_mode, parallel_run_write_policy, comparison_epoch
         FROM workspace_migration_states WHERE workspace_id = {workspace_id}"
    )
    .select_one_as()
    .await?
    .expect("workspace migration state");
    let next_epoch = state.comparison_epoch + 1;
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    let current_authoritative_system = state.current_authoritative_system;
    let previous_interaction_mode = state.migration_interaction_mode;
    let previous_write_policy = state.parallel_run_write_policy;
    let next_policy = next_write_policy.map(str::to_string);
    db::query!(
        "INSERT INTO workspace_migration_state_events (
             id, workspace_id, workspace_migration_state_id, event_type,
             previous_authoritative_system, next_authoritative_system,
             previous_interaction_mode, next_interaction_mode,
             previous_write_policy, next_write_policy, comparison_epoch,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {state.id}, 'authority_transition',
             {current_authoritative_system}, {current_authoritative_system},
             {previous_interaction_mode}, {next_interaction_mode},
             {previous_write_policy}, {next_policy}, {next_epoch},
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE workspace_migration_states
         SET migration_interaction_mode = {next_interaction_mode},
             parallel_run_write_policy = {next_policy},
             comparison_epoch = {next_epoch},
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

async fn operational_write_input(workspace_id: Uuid) -> laravel::Result<app::accounting::journal::CreateJournalInput> {
    let accounts: Vec<OperationalWriteAccountRow> = db::query!(
        "SELECT id, account_number FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number IN ('10100', '40100')"
    )
    .select_as()
    .await?;
    let cash_id = accounts
        .iter()
        .find(|row| row.account_number == "10100")
        .expect("cash account")
        .id;
    let sales_id = accounts
        .iter()
        .find(|row| row.account_number == "40100")
        .expect("sales account")
        .id;
    Ok(app::accounting::journal::CreateJournalInput {
        entry_date: Date::new(2026, 12, 1).expect("date"),
        transaction_type: app::accounting::journal::TransactionKind::Journal,
        description: "Operational write after migration onboarding".to_string(),
        reference: Some("LIVE-WRITE".to_string()),
        currency_code: "PHP".to_string(),
        exchange_rate: None,
        party_id: None,
        idempotency_key: Some("reviewer-live-write".to_string()),
        lines: vec![
            app::accounting::journal::JournalLineInput {
                account_id: cash_id,
                description: None,
                debit: laravel::numeric::Decimal::from(25_i64),
                credit: laravel::numeric::Decimal::from(0_i64),
                party_id: None,
                tax_code_id: None,
                dimension_id: None,
            },
            app::accounting::journal::JournalLineInput {
                account_id: sales_id,
                description: None,
                debit: laravel::numeric::Decimal::from(0_i64),
                credit: laravel::numeric::Decimal::from(25_i64),
                party_id: None,
                tax_code_id: None,
                dimension_id: None,
            },
        ],
    })
}

#[laravel::test]
async fn reviewer_operational_journal_writes_after_import_are_hard_blocked_before_commit(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "reviewer-live-write", balanced_journal_csv()).await?;
    let actor_user_id = user.id as i64;
    with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            let input = operational_write_input(workspace_id).await?;
            let manual_err = app::accounting::journal::JournalService::create_journal(
                workspace_id,
                "PHP",
                actor_user_id,
                input.clone(),
                true,
            )
            .await
            .expect_err("ordinary manual journal creation must be hard-blocked in migration trial");
            assert!(
                manual_err.to_string().contains("hard-blocked") && manual_err.to_string().contains("migration trial"),
                "unexpected manual-write error: {manual_err}"
            );
            let import_err = app::accounting::journal::JournalService::create_import_journal(
                workspace_id,
                "PHP",
                actor_user_id,
                input,
                true,
            )
            .await
            .expect_err("ordinary import journal creation must be hard-blocked in migration trial");
            assert!(
                import_err.to_string().contains("hard-blocked"),
                "unexpected import-write error: {import_err}"
            );
            let bank_import_err = app::accounting::LedgerTransferService::commit_bank_import(
                workspace_id,
                "PHP",
                actor_user_id,
                WorkspaceRole::Owner,
                &app::accounting::BankImportRequest {
                    bank_account_id: str::uuid(),
                    default_category_id: str::uuid(),
                    date_format: "YYYY-MM-DD".to_string(),
                    positive_is_inflow: true,
                    post: false,
                    rows: Vec::new(),
                },
            )
            .await
            .expect_err("bank-import commit entry must be hard-blocked before per-row outcome writes");
            assert!(
                bank_import_err.to_string().contains("hard-blocked"),
                "unexpected bank-import error: {bank_import_err}"
            );
            let journal_import_err = app::accounting::LedgerTransferService::commit_journal_import(
                workspace_id,
                "PHP",
                actor_user_id,
                WorkspaceRole::Owner,
                &app::accounting::JournalImportRequest {
                    date_format: "YYYY-MM-DD".to_string(),
                    post: false,
                    rows: Vec::new(),
                },
            )
            .await
            .expect_err("journal-import commit entry must be hard-blocked before per-group outcome writes");
            assert!(
                journal_import_err.to_string().contains("hard-blocked"),
                "unexpected journal-import error: {journal_import_err}"
            );
            Ok(())
        },
    )
    .await?;

    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(journal_count, 0);

    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    let migration_journal_id = result.outcomes[0].journal_header_id;
    with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            let void_err = app::accounting::journal::JournalService::void_journal(
                workspace_id,
                actor_user_id,
                migration_journal_id,
            )
            .await
            .expect_err("ordinary voiding of a migration journal must remain hard-blocked");
            assert!(
                void_err.to_string().contains("hard-blocked"),
                "unexpected void error: {void_err}"
            );
            let post_err =
                app::accounting::journal::JournalService::post_draft(workspace_id, actor_user_id, migration_journal_id)
                    .await
                    .expect_err("ordinary posting through the operational path must remain hard-blocked");
            assert!(
                post_err.to_string().contains("hard-blocked"),
                "unexpected post error: {post_err}"
            );
            let amend_err = app::accounting::journal::JournalService::amend_journal(
                workspace_id,
                "PHP",
                actor_user_id,
                migration_journal_id,
                app::accounting::journal::AmendJournalInput {
                    amendment_date: Date::new(2026, 12, 2).expect("date"),
                    reason: "ordinary operational amendment".to_string(),
                    replacement: None,
                },
            )
            .await
            .expect_err("ordinary amendment/reversal must remain hard-blocked");
            assert!(
                amend_err.to_string().contains("hard-blocked"),
                "unexpected amend error: {amend_err}"
            );
            Ok(())
        },
    )
    .await?;
    Ok(())
}

#[laravel::test]
async fn shadow_hard_read_only_blocks_every_ordinary_journal_mutation_path(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "shadow-hard-readonly", balanced_journal_csv()).await?;
    let actor_user_id = user.id as i64;
    let result = commit(workspace_id, batch_id, &user).await?;
    let migration_journal_id = result.outcomes[0].journal_header_id;
    transition_authority_mode(
        workspace_id,
        actor_user_id,
        "quickbooks_authoritative_shadow",
        Some("hard_read_only"),
    )
    .await?;

    with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            let input = operational_write_input(workspace_id).await?;
            for (label, outcome) in [
                (
                    "manual create",
                    app::accounting::journal::JournalService::create_journal(
                        workspace_id,
                        "PHP",
                        actor_user_id,
                        input.clone(),
                        true,
                    )
                    .await
                    .map(|_| ()),
                ),
                (
                    "import create",
                    app::accounting::journal::JournalService::create_import_journal(
                        workspace_id,
                        "PHP",
                        actor_user_id,
                        input.clone(),
                        true,
                    )
                    .await
                    .map(|_| ()),
                ),
            ] {
                let err = outcome.expect_err("{label} must be hard-blocked in hard-read-only shadow mode");
                assert!(
                    err.to_string().contains("hard-blocked") && err.to_string().contains("hard-read-only shadow"),
                    "unexpected {label} error: {err}"
                );
            }

            let update_input = app::accounting::journal::UpdateDraftInput {
                entry_date: input.entry_date,
                description: input.description.clone(),
                reference: input.reference.clone(),
                currency_code: input.currency_code.clone(),
                exchange_rate: input.exchange_rate,
                party_id: input.party_id,
                lines: input.lines.clone(),
            };
            let update_err = app::accounting::journal::JournalService::update_draft(
                workspace_id,
                "PHP",
                actor_user_id,
                migration_journal_id,
                update_input,
            )
            .await
            .expect_err("update_draft must be hard-blocked in hard-read-only shadow mode");
            assert!(
                update_err.to_string().contains("hard-read-only shadow"),
                "unexpected update error: {update_err}"
            );
            let delete_err = app::accounting::journal::JournalService::delete_draft(
                workspace_id,
                actor_user_id,
                migration_journal_id,
            )
            .await
            .expect_err("delete_draft must be hard-blocked in hard-read-only shadow mode");
            assert!(
                delete_err.to_string().contains("hard-read-only shadow"),
                "unexpected delete error: {delete_err}"
            );
            let post_err =
                app::accounting::journal::JournalService::post_draft(workspace_id, actor_user_id, migration_journal_id)
                    .await
                    .expect_err("post_draft must be hard-blocked in hard-read-only shadow mode");
            assert!(
                post_err.to_string().contains("hard-read-only shadow"),
                "unexpected post error: {post_err}"
            );
            let void_err = app::accounting::journal::JournalService::void_journal(
                workspace_id,
                actor_user_id,
                migration_journal_id,
            )
            .await
            .expect_err("void_journal must be hard-blocked in hard-read-only shadow mode");
            assert!(
                void_err.to_string().contains("hard-read-only shadow"),
                "unexpected void error: {void_err}"
            );
            let metadata_err = app::accounting::journal::JournalService::update_posted_metadata(
                workspace_id,
                actor_user_id,
                migration_journal_id,
                app::accounting::journal::UpdatePostedMetadataInput {
                    reference: Some("MUTATED".to_string()),
                    line_updates: Vec::new(),
                },
            )
            .await
            .expect_err("posted metadata update must be hard-blocked in hard-read-only shadow mode");
            assert!(
                metadata_err.to_string().contains("hard-read-only shadow"),
                "unexpected metadata error: {metadata_err}"
            );
            let amend_err = app::accounting::journal::JournalService::amend_journal(
                workspace_id,
                "PHP",
                actor_user_id,
                migration_journal_id,
                app::accounting::journal::AmendJournalInput {
                    amendment_date: Date::new(2026, 12, 2).expect("date"),
                    reason: "ordinary operational amendment".to_string(),
                    replacement: None,
                },
            )
            .await
            .expect_err("amendment must be hard-blocked in hard-read-only shadow mode");
            assert!(
                amend_err.to_string().contains("hard-read-only shadow"),
                "unexpected amend error: {amend_err}"
            );
            let batch_update_err = app::accounting::ledger_batch::LedgerBatchService::batch_update(
                app::accounting::ledger_batch::BatchUpdateRequest {
                    workspace_id,
                    functional_currency: "PHP".to_string(),
                    actor_user_id,
                    role: WorkspaceRole::Owner,
                    ids: vec![migration_journal_id],
                    updates: app::accounting::ledger_batch::BatchJournalUpdates {
                        party_id: Some(None),
                        ..Default::default()
                    },
                    line_account_id: None,
                    reason: Some("shadow batch probe".to_string()),
                },
            )
            .await
            .expect_err("batch update must fail at its authority-guarded entry in hard-read-only shadow mode");
            assert!(
                batch_update_err.to_string().contains("hard-read-only shadow"),
                "unexpected batch-update error: {batch_update_err}"
            );
            let batch_delete_err = app::accounting::ledger_batch::LedgerBatchService::batch_delete(
                workspace_id,
                actor_user_id,
                WorkspaceRole::Owner,
                vec![migration_journal_id],
            )
            .await
            .expect_err("batch delete must fail at its authority-guarded entry in hard-read-only shadow mode");
            assert!(
                batch_delete_err.to_string().contains("hard-read-only shadow"),
                "unexpected batch-delete error: {batch_delete_err}"
            );
            let match_err = app::accounting::ledger_batch::LedgerBatchService::match_confirm(
                workspace_id,
                actor_user_id,
                WorkspaceRole::Owner,
                migration_journal_id,
                migration_journal_id,
                "duplicate merge",
                "shadow-match-probe",
            )
            .await
            .expect_err("duplicate-match voiding must be hard-blocked in hard-read-only shadow mode");
            assert!(
                match_err.to_string().contains("hard-read-only shadow"),
                "unexpected match error: {match_err}"
            );
            Ok(())
        },
    )
    .await?;

    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(
        journal_count, 1,
        "hard-read-only shadow mode allowed a new operational journal"
    );

    transition_authority_mode(
        workspace_id,
        actor_user_id,
        "quickbooks_authoritative_shadow",
        Some("drift_allowed"),
    )
    .await?;
    with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            let input = operational_write_input(workspace_id).await?;
            app::accounting::journal::JournalService::create_journal(workspace_id, "PHP", actor_user_id, input, true)
                .await?;
            Ok(())
        },
    )
    .await?;
    Ok(())
}

async fn hold_authority_lock_then_freeze(
    app: Application,
    workspace_id: Uuid,
    actor_user_id: i64,
) -> laravel::Result<(
    tokio::task::JoinHandle<laravel::Result<()>>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
)> {
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder = tokio::spawn(async move {
        app.scope(async move || {
            let conn = db::default_connection()?.outside_transaction();
            conn.transaction(async move |tx| {
                let state: Option<(Uuid, String, String, Option<String>, i64)> = db::query!(
                    tx,
                    "SELECT id, current_authoritative_system, migration_interaction_mode, parallel_run_write_policy, comparison_epoch
                     FROM workspace_migration_states
                     WHERE workspace_id = {workspace_id}
                     FOR NO KEY UPDATE"
                )
                .select_one_as()
                .await?;
                let Some((state_id, authoritative_system, previous_mode, previous_policy, epoch)) = state else {
                    return Err(laravel::Error::msg("workspace migration state missing"));
                };
                let _ = locked_tx.send(());
                let _ = release_rx.await;

                let next_epoch = epoch + 1;
                let event_id = str::uuid();
                let correlation_id = str::uuid();
                let next_mode = "cutover_frozen";
                let next_policy = Some("hard_read_only".to_string());
                db::query!(
                    tx,
                    "INSERT INTO workspace_migration_state_events (
                         id, workspace_id, workspace_migration_state_id, event_type,
                         previous_authoritative_system, next_authoritative_system,
                         previous_interaction_mode, next_interaction_mode,
                         previous_write_policy, next_write_policy, comparison_epoch,
                         actor_type, actor_user_id, correlation_id
                     ) VALUES (
                         {event_id}, {workspace_id}, {state_id}, 'authority_transition',
                         {authoritative_system}, {authoritative_system},
                         {previous_mode}, {next_mode},
                         {previous_policy}, {next_policy}, {next_epoch},
                         'user', {actor_user_id}, {correlation_id}
                     )"
                )
                .insert()
                .await?;
                db::query!(
                    tx,
                    "UPDATE workspace_migration_states
                     SET migration_interaction_mode = {next_mode},
                         parallel_run_write_policy = {next_policy},
                         comparison_epoch = {next_epoch},
                         version = version + 1,
                         actor_type = 'user',
                         actor_user_id = {actor_user_id},
                         correlation_id = {correlation_id},
                         updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {state_id}"
                )
                .statement()
                .await?;
                Ok(())
            })
            .await
        })
        .await
    });
    Ok((holder, locked_rx, release_tx))
}

async fn wait_for_authority_state_lock_wait(app: &Application) -> laravel::Result<()> {
    app.scope(async move || {
        let conn = db::default_connection()?.outside_transaction();
        for _ in 0..100 {
            let waiting: bool = db::query!(
                conn.clone(),
                "SELECT EXISTS(
                    SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database()
                      AND wait_event_type = 'Lock'
                      AND position('workspace_migration_states' in query) > 0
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
            "timed out waiting for journal mutation to serialize on the workspace authority state row",
        ))
    })
    .await
}

async fn hold_journal_row_lock(
    app: Application,
    workspace_id: Uuid,
    journal_id: Uuid,
) -> laravel::Result<(
    tokio::task::JoinHandle<laravel::Result<()>>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
)> {
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder = tokio::spawn(async move {
        app.scope(async move || {
            let conn = db::default_connection()?.outside_transaction();
            conn.transaction(async move |tx| {
                let locked: Option<Uuid> = db::query!(
                    tx,
                    "SELECT id FROM journal_headers
                     WHERE workspace_id = {workspace_id} AND id = {journal_id}
                     FOR UPDATE"
                )
                .scalar()
                .await?;
                if locked.is_none() {
                    return Err(laravel::Error::msg("journal row missing for lock-order fixture"));
                }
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

async fn wait_for_workspace_lock_before_journal_wait(app: &Application) -> laravel::Result<()> {
    app.scope(async move || {
        let conn = db::default_connection()?.outside_transaction();
        for _ in 0..100 {
            let waiting_pid: Option<i32> = db::query!(
                conn.clone(),
                "SELECT pid
                 FROM pg_stat_activity
                 WHERE datname = current_database()
                   AND wait_event_type = 'Lock'
                   AND position('journal_headers' in query) > 0
                 ORDER BY backend_start DESC
                 LIMIT 1"
            )
            .scalar()
            .await?;
            if let Some(pid) = waiting_pid {
                let holds_workspace_lock: bool = db::query!(
                    conn.clone(),
                    "SELECT EXISTS(
                        SELECT 1
                        FROM pg_locks locks
                        JOIN pg_class relation ON relation.oid = locks.relation
                        WHERE locks.pid = {pid}
                          AND locks.locktype IN ('relation', 'tuple')
                          AND locks.mode IN ('RowShareLock', 'ShareLock')
                          AND locks.granted
                          AND relation.relname = 'workspaces'
                    )"
                )
                .scalar()
                .await?
                .unwrap_or(false);
                if holds_workspace_lock {
                    return Ok(());
                }
                return Err(laravel::Error::msg(
                    "journal mutation reached its journal-row wait without holding the workspace row lock",
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Err(laravel::Error::msg(
            "timed out waiting for journal mutation to reach its journal-row lock wait",
        ))
    })
    .await
}

#[laravel::test]
async fn journal_mutation_serializes_with_cutover_freeze_authority_transition(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_journal_history_app().await?;
    let result = async {
        let fixture_app = external_app.clone();
        let slug = format!("cutover-freeze-race-{}", str::uuid().simple());
        let (workspace_id, actor_user_id, migration_journal_id) = external_app
            .scope(async move || {
                let (workspace_id, user, batch_id) =
                    prepare_full_history_batch(&fixture_app, &slug, balanced_journal_csv()).await?;
                let actor_user_id = user.id as i64;
                let result = commit(workspace_id, batch_id, &user).await?;
                transition_authority_mode(
                    workspace_id,
                    actor_user_id,
                    "quickbooks_authoritative_shadow",
                    Some("drift_allowed"),
                )
                .await?;
                Ok::<(Uuid, i64, Uuid), laravel::Error>((
                    workspace_id,
                    actor_user_id,
                    result.outcomes[0].journal_header_id,
                ))
            })
            .await?;

        let (holder, locked_rx, release_tx) =
            hold_authority_lock_then_freeze(external_app.clone(), workspace_id, actor_user_id).await?;
        locked_rx
            .await
            .map_err(|_| laravel::Error::msg("authority-state lock signal missing"))?;

        let mutation_app = external_app.clone();
        let mutation = tokio::spawn(async move {
            mutation_app
                .scope(async move || {
                    with_workspace_context(
                        workspace_id,
                        Some(actor_user_id),
                        WorkspaceRole::Owner,
                        async move |_ctx| {
                            app::accounting::journal::JournalService::void_journal(
                                workspace_id,
                                actor_user_id,
                                migration_journal_id,
                            )
                            .await
                        },
                    )
                    .await
                })
                .await
        });
        wait_for_authority_state_lock_wait(&external_app).await?;
        let _ = release_tx.send(());
        let outcome = mutation.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
        let err = outcome.expect_err("journal mutation must fail closed after the cutover freeze wins the transition");
        assert!(
            err.to_string().contains("hard-blocked") && err.to_string().contains("cutover freeze"),
            "unexpected mutation error: {err}"
        );
        holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;

        let status = external_app
            .scope(async move || {
                let status: String = db::query!(
                    "SELECT status FROM journal_headers WHERE workspace_id = {workspace_id} AND id = {migration_journal_id}"
                )
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("migration journal missing"))?;
                Ok::<String, laravel::Error>(status)
            })
            .await?;
        assert_eq!(
            status, "posted",
            "raced cutover freeze did not prevent the operational void"
        );
        Ok(())
    }
    .await;
    drop(external_app);
    cleanup_external_journal_history_database(external_database).await?;
    result
}

#[laravel::test]
async fn journal_mutation_locks_workspace_before_journal_row(_app: Application) -> laravel::Result<()> {
    let (external_app, external_database) = external_journal_history_app().await?;
    let result = async {
        let fixture_app = external_app.clone();
        let slug = format!("workspace-journal-lock-order-{}", str::uuid().simple());
        let (workspace_id, actor_user_id, migration_journal_id) = external_app
            .scope(async move || {
                let (workspace_id, user, batch_id) =
                    prepare_full_history_batch(&fixture_app, &slug, balanced_journal_csv()).await?;
                let actor_user_id = user.id as i64;
                let result = commit(workspace_id, batch_id, &user).await?;
                transition_authority_mode(
                    workspace_id,
                    actor_user_id,
                    "quickbooks_authoritative_shadow",
                    Some("drift_allowed"),
                )
                .await?;
                Ok::<(Uuid, i64, Uuid), laravel::Error>((
                    workspace_id,
                    actor_user_id,
                    result.outcomes[0].journal_header_id,
                ))
            })
            .await?;

        let (holder, locked_rx, release_tx) =
            hold_journal_row_lock(external_app.clone(), workspace_id, migration_journal_id).await?;
        locked_rx
            .await
            .map_err(|_| laravel::Error::msg("journal-row lock signal missing"))?;

        let mutation_app = external_app.clone();
        let mutation = tokio::spawn(async move {
            mutation_app
                .scope(async move || {
                    with_workspace_context(
                        workspace_id,
                        Some(actor_user_id),
                        WorkspaceRole::Owner,
                        async move |_ctx| {
                            app::accounting::journal::JournalService::void_journal(
                                workspace_id,
                                actor_user_id,
                                migration_journal_id,
                            )
                            .await
                        },
                    )
                    .await
                })
                .await
        });
        wait_for_workspace_lock_before_journal_wait(&external_app).await?;
        let _ = release_tx.send(());
        let outcome = mutation.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
        outcome?;
        holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;

        let status = external_app
            .scope(async move || {
                let status: String = db::query!(
                    "SELECT status FROM journal_headers WHERE workspace_id = {workspace_id} AND id = {migration_journal_id}"
                )
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("migration journal missing"))?;
                Ok::<String, laravel::Error>(status)
            })
            .await?;
        assert_eq!(status, "void", "mutation did not complete after the journal-row lock released");
        Ok(())
    }
    .await;
    drop(external_app);
    cleanup_external_journal_history_database(external_database).await?;
    result
}

#[laravel::test]
async fn journal_history_commit_revalidates_no_operational_ledger_effects_fail_closed(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        prepare_full_history_batch(&app, "journal-live-defense", balanced_journal_csv()).await?;
    db::query!(
        "INSERT INTO journal_headers (
             id, workspace_id, entry_number, entry_date, transaction_type, status, description,
             reference, currency_code, created_by, source
         ) VALUES (
             gen_random_uuid(), {workspace_id}, 'LIVE-LEAK-1', DATE '2026-12-01', 'journal', 'draft',
             'raced operational ledger write', 'LIVE-WRITE', 'PHP', {user.id}, 'manual'
         )"
    )
    .insert()
    .await?;

    let err = commit(workspace_id, batch_id, &user)
        .await
        .expect_err("commit must reject leaked operational ledger effects");
    assert!(
        err.to_string().contains("empty of production ledger effects"),
        "unexpected error: {err}"
    );
    let operation_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'commit_journal_history'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(operation_count, 0);
    let journal_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(journal_count, 1);
    Ok(())
}

async fn insert_unsigned_policy_successor(
    workspace_id: Uuid,
    actor_user_id: i64,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<Uuid> {
    let successor = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_mappings (
             id, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
             subject_object_identity_id, source_display_metadata, dependency_input_json, dependency_input_sha256,
             proposed_target_type, proposed_target_id, decision_action, status, confidence_basis_points,
             evidence_metadata, resolution_reason, mapping_version, supersedes_mapping_id,
             actor_type, actor_user_id, correlation_id
         )
         SELECT {successor}, workspace_id, root_batch_id, introduced_batch_id, subject_type, subject_key,
                subject_object_identity_id, source_display_metadata, dependency_input_json, dependency_input_sha256,
                proposed_target_type, proposed_target_id, decision_action, 'proposed', confidence_basis_points,
                evidence_metadata, NULL, mapping_version + 1, id,
                'user', {actor_user_id}, {correlation_id}
         FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND subject_key = {subject_key}
           AND status = 'approved'
           AND mapping_version = (
               SELECT max(head.mapping_version)
               FROM migration_mappings head
               WHERE head.workspace_id = migration_mappings.workspace_id
                 AND head.root_batch_id = migration_mappings.root_batch_id
                 AND head.subject_type = migration_mappings.subject_type
                 AND head.subject_key = migration_mappings.subject_key
           )"
    )
    .insert()
    .await?;
    let state_correlation_id = str::uuid();
    let updated_state: Option<Uuid> = db::query!(
        "UPDATE migration_mapping_states
         SET current_mapping_id = {successor}, status = 'approved', version = version + 1,
             actor_type = 'user', actor_user_id = {actor_user_id}, correlation_id = {state_correlation_id}, updated_at = now()
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND subject_key = {subject_key}
         RETURNING id"
    )
    .scalar()
    .await?;
    if updated_state.is_none() {
        return Err(laravel::Error::msg("policy mapping state missing"));
    }
    Ok(successor)
}

#[laravel::test]
async fn journal_policy_prerequisites_use_latest_approved_chain_after_evidence_refresh(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "journal-policy-chain").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "journal-policy-chain-import",
        fixture_zip(None, Some(opening_csv())),
        "opening_balance_only",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    approve_opening_policy(workspace_id, &user, "opening_balance_only").await?;

    let actor_user_id = user.id as i64;
    let opening_key = "opening_balance_policy:opening_balance_only:2026-11-30";
    let currency_successor =
        insert_unsigned_policy_successor(workspace_id, actor_user_id, "currency", "currency:PHP").await?;
    let opening_successor =
        insert_unsigned_policy_successor(workspace_id, actor_user_id, "opening_balance_policy", opening_key).await?;
    let successor_rows: Vec<(String, Uuid, i32, String, String)> = db::query!(
        "SELECT state.subject_type, current.id, current.mapping_version, current.status, state.status
         FROM migration_mapping_states state
         JOIN migration_mappings current
           ON current.workspace_id = state.workspace_id
          AND current.id = state.current_mapping_id
         WHERE state.workspace_id = {workspace_id}
           AND state.subject_type IN ('currency', 'opening_balance_policy')
         ORDER BY state.subject_type"
    )
    .select_as()
    .await?;
    assert_eq!(successor_rows.len(), 2);
    let expected_successors = BTreeSet::from([currency_successor, opening_successor]);
    let actual_successors = successor_rows
        .iter()
        .map(|(_, id, _, _, _)| *id)
        .collect::<BTreeSet<_>>();
    assert_eq!(actual_successors, expected_successors);
    for (_, _, _, mapping_status, state_status) in &successor_rows {
        assert_ne!(
            mapping_status, "approved",
            "evidence-only successor must remain unsigned"
        );
        assert_eq!(state_status, "approved", "terminal approved state carries forward");
    }

    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    assert!(result.outcomes[0].opening_balance);
    Ok(())
}

async fn copy_root_archive_artifact(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<()> {
    let artifact_id = str::uuid();
    let artifact_correlation_id = str::uuid();
    let actor_user_id = user.id as i64;
    db::query!(
        "INSERT INTO migration_source_artifacts (
             id, workspace_id, batch_id, artifact_kind, filename, content_type, byte_size,
             storage_reference, content_sha256, payload_sha256, parser_version, encryption_state,
             redaction_state, retention_class, metadata, actor_type, actor_user_id, correlation_id, data
         )
         SELECT {artifact_id}, workspace_id, {batch_id}, artifact_kind, filename, content_type, byte_size,
                storage_reference, content_sha256, payload_sha256, parser_version, encryption_state,
                redaction_state, retention_class, metadata, 'user', {actor_user_id}, {artifact_correlation_id}, data
         FROM migration_source_artifacts
         WHERE workspace_id = {workspace_id} AND batch_id = {root_batch_id}
         ORDER BY created_at ASC, id ASC
         LIMIT 1"
    )
    .insert()
    .await?;
    Ok(())
}

async fn insert_verified_final_archive_batch(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    user: &User,
    key: &str,
) -> laravel::Result<Uuid> {
    let batch_id = str::uuid();
    let correlation_id = str::uuid();
    let config = json!({"test_final_archive_batch": key});
    let config_hash = dependency_input_sha256(&config);
    let source_snapshot_hash: String = db::query!(
        "SELECT source_snapshot_sha256 FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {root_batch_id}"
    )
    .scalar()
    .await?
    .expect("root source snapshot hash");
    let actor_user_id = user.id as i64;
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, source_system,
             import_lane, migration_mode, cutoff_date, operation_scope_type, operation_scope_key,
             functional_currency, timezone, status, source_snapshot_sha256, batch_config_json,
             batch_config_sha256, idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {batch_id}, {workspace_id}, 'final_archive', {root_batch_id}, {root_batch_id}, 'quickbooks_online',
             'file_export', 'full_history', '2026-11-30', 'archive_retention', 'final-archive-test',
             'PHP', 'Asia/Manila', 'verified', {source_snapshot_hash}, {config},
             {config_hash}, {key}, {correlation_id}, 'user', {actor_user_id}
         )"
    )
    .insert()
    .await?;

    copy_root_archive_artifact(workspace_id, root_batch_id, batch_id, user).await?;
    Ok(batch_id)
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

async fn supersede_first_account_object_nonmaterially(
    workspace_id: Uuid,
    batch_id: Uuid,
    actor_user_id: i64,
) -> laravel::Result<(Uuid, Uuid, Uuid)> {
    #[derive(db::FromRow)]
    struct AccountObjectRow {
        object_identity_id: Uuid,
        migration_object_id: Uuid,
        object_version_number: i32,
        canonical_payload_json: Value,
    }
    let current: AccountObjectRow = db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.object_version_number,
                objects.canonical_payload_json
         FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.id = states.current_migration_object_id
         WHERE objects.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND objects.source_object_type = 'account'
         ORDER BY objects.object_identity_id ASC
         LIMIT 1"
    )
    .select_one_as()
    .await?
    .expect("account object chain");
    let mut payload = current.canonical_payload_json;
    payload["fields"]["name"] = json!("  CARRIED   FORWARD ACCOUNT  ");
    let payload_sha256 = dependency_input_sha256(&payload);
    let next_version = current.object_version_number + 1;
    let object_dedupe_sha256 = dependency_input_sha256(&json!({
        "object_version_number": next_version,
        "payload_sha256": payload_sha256,
        "presence_state": "present",
    }));
    let new_object_id = str::uuid();
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    let transition_correlation_id = str::uuid();
    let metadata = json!({"verification_carry_forward_test": true});
    let object_identity_id = current.object_identity_id;
    let supersedes_migration_object_id = current.migration_object_id;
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
                 {new_object_id}, {workspace_id}, {batch_id}, {object_identity_id}, {next_version},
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
                 'supersession', 'verification carry-forward object version', {metadata}, 'user', {actor_user_id},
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
    Ok((object_identity_id, supersedes_migration_object_id, new_object_id))
}

async fn verify_final_cutover(
    workspace_id: Uuid,
    batch_id: Uuid,
    user: &User,
) -> laravel::Result<app::migration::verification::VerificationRunResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_final_cutover(workspace_id, batch_id, user.id as i64).await
        },
    )
    .await
}

async fn import_generate_and_approve(app: &Application, slug: &str, csv: &str) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        fixture_zip(Some(csv), None),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    Ok((workspace_id, user, batch_id))
}

fn create_new_account_fixture_zip() -> Vec<u8> {
    let mut files = reference_files();
    files[0].1 = concat!(
        "QuickBooks Accounts Export\n",
        "name,account_number,account_type,subtype,currency,institution_name,account_mask\n",
        "Cash on Hand,10100,asset,cash,php,Bank of the Philippine Islands,8821\n",
        "Sales Revenue - Vatable,40100,revenue,sales,php,,\n",
        "Office Supplies,x900,expense,office,php,,\n"
    )
    .as_bytes()
    .to_vec();
    files.push((
        "Journal.csv",
        concat!(
            "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
            "2026-11-01,Journal,T-CN,Create-new debit,Office Supplies,10.00000001,,,,,,posted,\n",
            "2026-11-01,Journal,T-CN,Create-new credit,Cash on Hand,,10.00000001,,,,,posted,\n"
        )
        .as_bytes()
        .to_vec(),
    ));
    zip_files(files)
}

#[laravel::test]
async fn precommit_validation_materializes_create_new_reference_targets(app: Application) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "verify-pre-create-new").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "verify-pre-create-new-import",
        create_new_account_fixture_zip(),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", "x900").await? {
        signoff(workspace_id, &user, mapping, "create_new", None, None, None).await?;
    }

    let verification = validate_precommit(workspace_id, batch_id, &user).await?;
    let exception_reasons: Vec<String> = db::query!(
        "SELECT reason_code || ': ' || owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    let object_states: Vec<(String, String, Option<String>, String)> = db::query!(
        "SELECT objects.source_object_type, states.disposition, states.exception_reason_code, objects.canonical_payload_json::text
         FROM migration_object_states states
         JOIN migration_objects objects ON objects.workspace_id = states.workspace_id AND objects.id = states.current_migration_object_id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id} AND objects.source_object_type = 'journal_entry'
         ORDER BY objects.object_identity_id"
    )
    .select_as()
    .await?;
    assert_eq!(
        verification.overall_result, "passed",
        "{exception_reasons:?} {object_states:?}"
    );
    assert_eq!(verification.batch_status, "ready_for_commit");

    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let committed = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(committed.journal_count, 1);
    transition_batch(workspace_id, batch_id, "committed").await?;
    let postcommit = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(postcommit.overall_result, "passed");
    assert_eq!(postcommit.batch_status, "verified");
    Ok(())
}

#[laravel::test]
async fn precommit_validation_passes_truthfully_replays_and_preserves_immutable_evidence(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-pre-pass", balanced_journal_csv()).await?;
    let path = format!("/w/verify-pre-pass/migration/batches/{batch_id}/pre-commit-validation");

    let response = app.post(&path).acting_as(&user).json(json!({})).await;
    response.assert_status(201);
    let verification = &response.json()["verification"];
    assert_eq!(verification["overall_result"], "passed");
    assert_eq!(verification["batch_status"], "ready_for_commit");
    assert_eq!(verification["verification_type"], "pre_commit_validation");
    let report_id = verification["verification_report_id"].as_str().expect("report id");
    let snapshot_id = verification["input_snapshot_id"].as_str().expect("snapshot id");
    assert!(verification["control_total_count"].as_i64().unwrap_or_default() >= 7);

    let replay = app.post(&path).acting_as(&user).json(json!({})).await;
    replay.assert_status(200);
    assert_eq!(replay.json()["verification"]["verification_report_id"], report_id);
    assert_eq!(replay.json()["verification"]["input_snapshot_id"], snapshot_id);
    assert_eq!(replay.json()["verification"]["idempotent_replay"], true);

    let counts: (i64, i64, i64, i64) = db::query!(
        "SELECT
            (SELECT COUNT(*)::bigint FROM migration_operations WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'validate_pre_commit'),
            (SELECT COUNT(*)::bigint FROM migration_verification_reports WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND verification_type = 'pre_commit_validation'),
            (SELECT COUNT(*)::bigint FROM migration_verification_input_snapshots WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}),
            (SELECT COUNT(*)::bigint FROM migration_control_totals WHERE workspace_id = {workspace_id} AND batch_id = {batch_id})"
    )
    .select_as()
    .await?
    .into_iter()
    .next()
    .expect("verification evidence counts");
    assert_eq!(counts.0, 1);
    assert_eq!(counts.1, 1);
    assert_eq!(counts.2, 1);
    assert!(counts.3 >= 7);

    let detail_path = format!("/w/verify-pre-pass/migration/verification-reports/{report_id}");
    let detail = app.get(&detail_path).acting_as(&user).await;
    detail.assert_status(200);
    assert_eq!(detail.json()["report"]["overall_result"], "passed");

    let report_uuid: Uuid = report_id.parse().expect("report uuid");
    let snapshot_uuid: Uuid = snapshot_id.parse().expect("snapshot uuid");
    let report_mutation = db::transaction(async move |tx| {
        db::query!(
            tx,
            "UPDATE migration_verification_reports SET overall_result = 'failed'
             WHERE workspace_id = {workspace_id} AND id = {report_uuid}"
        )
        .statement()
        .await
    })
    .await;
    assert!(report_mutation.is_err(), "verification report must be append-only");
    let snapshot_mutation = db::transaction(async move |tx| {
        db::query!(
            tx,
            "UPDATE migration_verification_input_snapshots SET canonical_inputs_json = '{{\"tampered\":true}}'::jsonb
             WHERE workspace_id = {workspace_id} AND id = {snapshot_uuid}"
        )
        .statement()
        .await
    })
    .await;
    assert!(
        snapshot_mutation.is_err(),
        "verification input snapshot must be immutable"
    );

    let control_id = str::uuid();
    db::query!(
        "INSERT INTO migration_control_totals (
             id, workspace_id, batch_id, verification_report_id, report_kind, subject_type, subject_key,
             measure, expected_value, actual_value, delta_value, canonical_comparison_sha256,
             tolerance_policy_json, result
         ) VALUES (
             {control_id}, {workspace_id}, {batch_id}, {report_uuid}, 'journal_count', 'batch', 'batch',
             'debit_total', 1.00000000, NULL, NULL,
             '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
             '{{\"policy\":\"test\"}}'::jsonb, 'unresolved'
         )"
    )
    .insert()
    .await?;
    let invalid_matched = db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO migration_control_totals (
                 id, workspace_id, batch_id, verification_report_id, report_kind, subject_type, subject_key,
                 measure, expected_value, actual_value, delta_value, canonical_comparison_sha256,
                 tolerance_policy_json, result
             ) VALUES (
                 gen_random_uuid(), {workspace_id}, {batch_id}, {report_uuid}, 'journal_count', 'batch', 'batch',
                 'credit_total', 1.00000000, NULL, NULL,
                 '1123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
                 '{{\"policy\":\"test\"}}'::jsonb, 'matched'
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        invalid_matched.is_err(),
        "one-sided control evidence must be stored only as unresolved, never as matched"
    );
    Ok(())
}

#[laravel::test]
async fn precommit_validation_surfaces_critical_mapping_exceptions_and_retries_after_approval(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "verify-pre-fail").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "verify-pre-fail-import",
        fixture_zip(Some(balanced_journal_csv()), None),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;

    let failed = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");
    assert_eq!(failed.batch_status, "validating");
    assert!(failed.critical_count > 0);
    let operation_status: String = db::query!(
        "SELECT status FROM migration_operations
         WHERE workspace_id = {workspace_id} AND id = {failed.operation_id}"
    )
    .scalar()
    .await?
    .expect("operation status");
    assert_eq!(operation_status, "failed");
    let reason_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {failed.verification_report_id}
           AND reason_code = 'mapping_not_approved'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(reason_count > 0);
    let currency_failures: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {failed.verification_report_id}
           AND reason_code = 'mapping_not_approved'
           AND owner_explanation LIKE '%currency PHP%'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        currency_failures, 1,
        "pre-commit validation must require exact currency-policy approval"
    );

    approve_common_mappings(workspace_id, &user).await?;
    let passed = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(passed.operation_id, failed.operation_id);
    assert_eq!(passed.overall_result, "passed");
    assert_eq!(passed.batch_status, "ready_for_commit");
    assert_ne!(passed.verification_report_id, failed.verification_report_id);
    let resolved_failures: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {failed.verification_report_id}
           AND reason_code = 'mapping_not_approved'
           AND status = 'resolved'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        resolved_failures, reason_count,
        "successful pre-commit retry must resolve superseded validation exceptions without rewriting immutable reports"
    );
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_partitions_report_controls_by_calendar_period(
    app: Application,
) -> laravel::Result<()> {
    let journal_csv = concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
        "2026-11-01,Journal,T-PERIOD,November sale,Cash on Hand,12.34000000,,Supplier Co,VAT12,Operations,Manila,posted,\n",
        "2026-11-01,Journal,T-PERIOD,November sale,Sales Revenue - Vatable,,12.34000000,,,,,posted,\n"
    );
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-period-partition", journal_csv).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;

    let header_id: Uuid =
        db::query!("SELECT id FROM journal_headers WHERE workspace_id = {workspace_id} ORDER BY entry_number LIMIT 1")
            .scalar()
            .await?
            .expect("migration journal header");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {header_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_ne!(verification.overall_result, "passed");
    assert_ne!(verification.batch_status, "verified");
    let exact_date_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND reason_code = 'journal_effect_oracle_mismatch'
           AND owner_explanation LIKE '%entry_date expected%'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(
        exact_date_exceptions > 0,
        "entry-date drift must fail exact journal object-to-header lineage binding"
    );
    let periods: Vec<(String, String, i64)> = db::query!(
        "SELECT period_start::text, result, COUNT(*)::bigint
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind IN ('trial_balance', 'balance_sheet', 'profit_and_loss')
         GROUP BY period_start::text, result
         ORDER BY period_start::text, result"
    )
    .select_as()
    .await?;
    let november_diffs = periods
        .iter()
        .filter(|(period, result, _)| period.starts_with("2026-11-01") && result == "documented_difference")
        .count();
    let december_rows = periods
        .iter()
        .filter(|(period, _, _)| period.starts_with("2026-12-01"))
        .count();
    assert!(
        november_diffs > 0,
        "cross-period entry-date drift must surface in November partitioned controls: {periods:?}"
    );
    assert!(
        december_rows > 0,
        "actual December effects must create a distinct December control partition: {periods:?}"
    );
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_compares_exact_scale8_controls_and_replays_truthfully(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-post-pass", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let committed = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(committed.journal_count, 1);
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.verification_type, "post_commit_verification");
    assert_eq!(verification.overall_result, "passed");
    assert_eq!(verification.batch_status, "verified");
    assert_eq!(verification.critical_count, 0);

    let journal_control: Vec<(String, String, String)> = db::query!(
        "SELECT expected_value::text, actual_value::text, result
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'journal_count' AND measure = 'debit_total'"
    )
    .select_as()
    .await?;
    let (expected, actual, result) = journal_control.into_iter().next().expect("journal control");
    let scale8 = Decimal::from_str("100.12345678").expect("scale-8 decimal");
    assert_eq!(Decimal::from_str(&expected).expect("expected decimal"), scale8);
    assert_eq!(Decimal::from_str(&actual).expect("actual decimal"), scale8);
    assert_eq!(result, "matched");
    let journal_count_control: Vec<(i64, i64, String)> = db::query!(
        "SELECT expected_count, actual_count, result
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'journal_count' AND measure = 'count'"
    )
    .select_as()
    .await?;
    let (expected_count, actual_count, count_result) =
        journal_count_control.into_iter().next().expect("journal count control");
    assert_eq!(expected_count, 1);
    assert_eq!(actual_count, 1);
    assert_eq!(count_result, "matched");
    let coverage: Vec<(String, i64)> = db::query!(
        "SELECT report_kind, COUNT(*)::bigint
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
         GROUP BY report_kind
         ORDER BY report_kind"
    )
    .select_as()
    .await?;
    let coverage = coverage.into_iter().collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(coverage.get("trial_balance"), Some(&2));
    assert_eq!(coverage.get("balance_sheet"), Some(&4));
    assert_eq!(coverage.get("profit_and_loss"), Some(&5));
    assert_eq!(coverage.get("cash_bank_balance"), Some(&1));
    assert_eq!(coverage.get("tax_summary"), Some(&1));
    let tax_control: Vec<(String, String)> = db::query!(
        "SELECT expected_value::text, result
         FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND report_kind = 'tax_summary'"
    )
    .select_as()
    .await?;
    assert_eq!(tax_control.len(), 1);
    assert_eq!(
        Decimal::from_str(&tax_control[0].0).expect("tax control decimal"),
        scale8
    );
    assert_eq!(tax_control[0].1, "matched");

    let mismatches: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND result IN ('documented_difference', 'unresolved')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(mismatches, 0);

    let replay = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.verification_report_id, verification.verification_report_id);
    assert_eq!(replay.input_snapshot_id, verification.input_snapshot_id);
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_serializes_concurrent_runs_to_exactly_one_report(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-post-race", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;
    transition_batch(workspace_id, batch_id, "committed").await?;

    let path = format!("/w/verify-post-race/migration/batches/{batch_id}/post-commit-verification");
    let first_path = path.clone();
    let second_path = path.clone();
    let first = async { app.post(&first_path).acting_as(&user).json(json!({})).await };
    let second = async { app.post(&second_path).acting_as(&user).json(json!({})).await };
    let (first_response, second_response) = tokio::join!(first, second);
    let mut statuses = [first_response.status(), second_response.status()];
    statuses.sort();
    assert_eq!(statuses, [200, 201], "concurrent verification statuses: {statuses:?}");
    let report_counts: (i64, i64) = db::query!(
        "SELECT
            (SELECT COUNT(*)::bigint FROM migration_operations
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = 'verify_post_commit'),
            (SELECT COUNT(*)::bigint FROM migration_verification_reports
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND verification_type = 'post_commit_verification')"
    )
    .select_as()
    .await?
    .into_iter()
    .next()
    .expect("verification concurrency counts");
    assert_eq!(report_counts, (1, 1));
    Ok(())
}

#[laravel::test]
async fn verification_reports_enforce_state_and_operation_prerequisites(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-truth", balanced_journal_csv()).await?;
    let err = verify_postcommit(workspace_id, batch_id, &user)
        .await
        .expect_err("post-commit verification before commit must be rejected");
    assert!(
        err.to_string().contains("committed, remediating, or verifying"),
        "unexpected error: {err}"
    );

    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    let replay = validate_precommit(workspace_id, batch_id, &user).await?;
    assert!(
        replay.idempotent_replay,
        "exact pre-commit validation replay must be idempotent"
    );

    let (synthetic_workspace_id, synthetic_user, synthetic_batch_id) =
        import_generate_and_approve(&app, "verify-missing-preop", balanced_journal_csv()).await?;
    advance_to_committing(synthetic_workspace_id, synthetic_batch_id).await?;
    apply_reference_data(synthetic_workspace_id, synthetic_batch_id, &synthetic_user).await?;
    commit(synthetic_workspace_id, synthetic_batch_id, &synthetic_user).await?;
    transition_batch(synthetic_workspace_id, synthetic_batch_id, "committed").await?;
    let err = verify_postcommit(synthetic_workspace_id, synthetic_batch_id, &synthetic_user)
        .await
        .expect_err("post-commit verification without a real pre-commit operation must be rejected");
    assert!(
        err.to_string()
            .contains("successful same-batch pre-commit validation operation"),
        "unexpected error: {err}"
    );
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_fails_closed_when_reference_target_mutates_after_commit(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-target-drift", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;
    transition_batch(workspace_id, batch_id, "committed").await?;

    let account_id: Uuid = db::query!(
        "SELECT account_id FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND target_type = 'account'
           AND link_kind = 'ownership'
           AND assertion_state = 'linked'
           AND account_id IS NOT NULL
         ORDER BY link_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("migration account target link");
    db::query!(
        "UPDATE accounts SET name = name || ' mutated'
         WHERE workspace_id = {workspace_id} AND id = {account_id}"
    )
    .statement()
    .await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "failed");
    assert_eq!(verification.batch_status, "remediation_required");
    assert!(verification.critical_count > 0);
    let integrity_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND reason_code = 'reference_target_integrity_mismatch'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert!(integrity_exceptions > 0);
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_fails_when_reference_link_departs_from_immutable_oracle(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user) = workspace(&app, "verify-link-oracle").await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        "verify-link-oracle-import",
        create_new_account_fixture_zip(),
        "full_history",
    )
    .await?;
    generate(workspace_id, batch_id, user.id as i64).await?;
    approve_common_mappings(workspace_id, &user).await?;
    for mapping in mapping_ids_for_dependency(workspace_id, "account", "account_number", "x900").await? {
        signoff(workspace_id, &user, mapping, "create_new", None, None, None).await?;
    }
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;

    let object_identity_id: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND source_object_type = 'account'
           AND canonical_payload_json -> 'fields' ->> 'account_number' = 'x900'
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("x900 object identity");
    let wrong_target = str::uuid();
    db::query!(
        "INSERT INTO accounts (
             id, workspace_id, parent_id, account_number, name, account_type, subtype,
             normal_balance, currency_code, description, is_system, is_active,
             bir_income_category, vat_classification, is_vat_exempt, default_atc_code
         ) VALUES (
             {wrong_target}, {workspace_id}, NULL, '99999', 'Unlinked Expense', 'expense', NULL,
             'debit', 'PHP', NULL, FALSE, TRUE, NULL, NULL, FALSE, NULL
         )"
    )
    .insert()
    .await?;
    let wrong_hash = dependency_input_sha256(&json!({
        "id": wrong_target,
        "account_number": "99999",
        "account_type": "expense",
        "currency_code": "PHP",
        "is_active": true,
        "name": "Unlinked Expense",
        "subtype": Value::Null,
    }));
    let wrong_link_id = str::uuid();
    let wrong_correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, account_id, target_hash_sha256, action, assertion_state, reason,
             approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
             approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
         )
         SELECT {wrong_link_id}, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                link_version + 1, id, {wrong_target}, {wrong_hash}, action, assertion_state, 'simulated reference application defect',
                approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, {wrong_correlation_id}
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
           AND link_kind = 'ownership'
           AND target_type = 'account'
           AND link_role = 'primary'
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .insert()
    .await?;

    transition_batch(workspace_id, batch_id, "committed").await?;
    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_ne!(
        verification.overall_result, "passed",
        "verification must independently reject committed reference lineage that departs from immutable approved evidence"
    );
    let mismatch_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND reason_code = 'reference_target_link_oracle_mismatch'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let verification_exceptions: Vec<(String, String)> = db::query!(
        "SELECT reason_code, owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert!(mismatch_exceptions > 0, "{verification_exceptions:?}");
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_fails_when_journal_reference_usage_link_departs_from_oracle(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-usage-link-oracle", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;

    let object_identity_id: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND source_object_type = 'journal_entry'
         ORDER BY object_identity_id
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("journal source object identity");
    let wrong_target = str::uuid();
    db::query!(
        "INSERT INTO accounts (
             id, workspace_id, parent_id, account_number, name, account_type, subtype,
             normal_balance, currency_code, description, is_system, is_active,
             bir_income_category, vat_classification, is_vat_exempt, default_atc_code
         ) VALUES (
             {wrong_target}, {workspace_id}, NULL, '99998', 'Wrong Usage Account', 'expense', NULL,
             'debit', 'PHP', NULL, FALSE, TRUE, NULL, NULL, FALSE, NULL
         )"
    )
    .insert()
    .await?;
    let wrong_hash = dependency_input_sha256(&json!({
        "id": wrong_target,
        "account_number": "99998",
        "account_type": "expense",
        "currency_code": "PHP",
        "is_active": true,
        "name": "Wrong Usage Account",
        "subtype": Value::Null,
    }));
    let wrong_link_id = str::uuid();
    let wrong_correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, account_id, target_hash_sha256, action, assertion_state, reason,
             operation_id, actor_type, actor_user_id, correlation_id
         )
         SELECT {wrong_link_id}, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                link_version + 1, id, {wrong_target}, {wrong_hash}, action, assertion_state, 'simulated journal usage lineage defect',
                operation_id, actor_type, actor_user_id, {wrong_correlation_id}
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
           AND link_kind = 'usage'
           AND target_type = 'account'
           AND link_role = 'account'
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .insert()
    .await?;

    transition_batch(workspace_id, batch_id, "committed").await?;
    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_ne!(
        verification.overall_result, "passed",
        "verification must independently reject committed journal reference usage lineage that departs from the immutable oracle"
    );
    let mismatch_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND reason_code = 'journal_reference_link_oracle_mismatch'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let verification_exceptions: Vec<(String, String)> = db::query!(
        "SELECT reason_code, owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert!(mismatch_exceptions > 0, "{verification_exceptions:?}");
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_matches_reversal_and_voided_lifecycle_evidence(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-reversal", reversal_and_voided_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    let committed = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(committed.journal_count, 3);
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "passed");
    assert_eq!(verification.batch_status, "verified");
    let mismatch_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_control_totals
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {verification.verification_report_id}
           AND result IN ('documented_difference', 'unresolved')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(mismatch_count, 0);
    Ok(())
}

#[laravel::test]
async fn postcommit_verification_snapshot_carries_forward_links_across_nonmaterial_object_versions(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, batch_id) =
        import_generate_and_approve(&app, "verify-carry-forward", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit(workspace_id, batch_id, &user).await?;
    let (object_identity_id, asserting_object_id, current_object_id) =
        supersede_first_account_object_nonmaterially(workspace_id, batch_id, user.id as i64).await?;
    transition_batch(workspace_id, batch_id, "committed").await?;

    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    let verification_exceptions: Vec<(String, String)> = db::query!(
        "SELECT reason_code, owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert_eq!(verification.overall_result, "passed", "{verification_exceptions:?}");
    let object_identity = object_identity_id.to_string();
    let head_version: i32 = db::query!(
        "SELECT (head.value ->> 'object_version_number')::integer
         FROM migration_verification_input_snapshots snapshots,
              LATERAL jsonb_array_elements(snapshots.object_chain_heads_json) head(value)
         WHERE snapshots.workspace_id = {workspace_id}
           AND snapshots.id = {verification.input_snapshot_id}
           AND head.value ->> 'object_identity_id' = {object_identity}"
    )
    .scalar()
    .await?
    .expect("carried object head in verification snapshot");
    assert_eq!(head_version, 2);
    let link_rows: Vec<(String, i32)> = db::query!(
        "SELECT link.value ->> 'migration_object_id', (link.value ->> 'link_version')::integer
         FROM migration_verification_input_snapshots snapshots,
              LATERAL jsonb_array_elements(snapshots.effective_target_links_json) link(value)
         WHERE snapshots.workspace_id = {workspace_id}
           AND snapshots.id = {verification.input_snapshot_id}
           AND link.value ->> 'object_identity_id' = {object_identity}
           AND link.value ->> 'target_type' = 'account'"
    )
    .select_as()
    .await?;
    assert_eq!(link_rows.len(), 1, "effective carried account links: {link_rows:?}");
    assert_eq!(link_rows[0].0, asserting_object_id.to_string());
    assert_eq!(link_rows[0].1, 1);
    assert_ne!(asserting_object_id, current_object_id);
    Ok(())
}

#[laravel::test]
async fn final_cutover_verification_is_distinct_evidence_only_and_explicitly_incomplete(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, root_batch_id) =
        import_generate_and_approve(&app, "verify-final", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, root_batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, root_batch_id, "committing").await?;
    apply_reference_data(workspace_id, root_batch_id, &user).await?;
    commit(workspace_id, root_batch_id, &user).await?;
    transition_batch(workspace_id, root_batch_id, "committed").await?;
    let postcommit = verify_postcommit(workspace_id, root_batch_id, &user).await?;
    assert_eq!(postcommit.overall_result, "passed");

    let final_batch_id =
        insert_verified_final_archive_batch(workspace_id, root_batch_id, &user, "verify-final-archive").await?;
    let final_verification = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_final_cutover(workspace_id, final_batch_id, user.id as i64).await
        },
    )
    .await?;
    assert_eq!(final_verification.verification_type, "final_cutover_verification");
    let final_exceptions: Vec<(String, String)> = db::query!(
        "SELECT reason_code, owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {final_verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert_eq!(final_verification.overall_result, "unresolved", "{final_exceptions:?}");
    assert_eq!(final_verification.batch_status, "verified");
    assert_eq!(final_verification.critical_count, 5);
    assert_ne!(final_verification.input_snapshot_id, postcommit.input_snapshot_id);
    let criterion_controls: Vec<(String, String)> = db::query!(
        "SELECT controls.subject_key, controls.result
         FROM migration_control_totals controls
         JOIN migration_exceptions exceptions
           ON exceptions.workspace_id = controls.workspace_id
          AND exceptions.control_total_id = controls.id
         WHERE controls.workspace_id = {workspace_id}
           AND controls.verification_report_id = {final_verification.verification_report_id}
           AND exceptions.reason_code = 'final_cutover_criterion_not_evaluated'
         ORDER BY controls.subject_key"
    )
    .select_as()
    .await?;
    let criterion_keys = criterion_controls
        .iter()
        .map(|(key, _)| key.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        criterion_keys,
        vec![
            "cutover_criterion:archive_manifest",
            "cutover_criterion:authority_epoch",
            "cutover_criterion:cutoff_acknowledgment",
            "cutover_criterion:runbook",
            "cutover_criterion:tax_signoff_gate",
        ]
    );
    assert!(criterion_controls.iter().all(|(_, result)| result == "unresolved"));

    let final_batch_status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {final_batch_id}"
    )
    .scalar()
    .await?
    .expect("final batch status");
    assert_eq!(final_batch_status, "verified");
    let input_evidence: (i64, i64) = db::query!(
        "SELECT jsonb_array_length(object_chain_heads_json)::bigint,
                jsonb_array_length(artifact_references_json)::bigint
         FROM migration_verification_input_snapshots
         WHERE workspace_id = {workspace_id} AND id = {final_verification.input_snapshot_id}"
    )
    .select_as()
    .await?
    .into_iter()
    .next()
    .expect("final input snapshot evidence");
    assert!(
        input_evidence.0 > 0,
        "final verification must bind root-chain object evidence"
    );
    assert!(
        input_evidence.1 > 0,
        "final verification must bind final archive artifact evidence"
    );
    Ok(())
}

#[laravel::test]
async fn final_cutover_verification_retry_remains_explicitly_incomplete(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, root_batch_id) =
        import_generate_and_approve(&app, "verify-final-missing-archive", balanced_journal_csv()).await?;
    let precommit = validate_precommit(workspace_id, root_batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, root_batch_id, "committing").await?;
    apply_reference_data(workspace_id, root_batch_id, &user).await?;
    commit(workspace_id, root_batch_id, &user).await?;
    transition_batch(workspace_id, root_batch_id, "committed").await?;
    let postcommit = verify_postcommit(workspace_id, root_batch_id, &user).await?;
    assert_eq!(postcommit.overall_result, "passed");

    let final_batch_id = str::uuid();
    let correlation_id = str::uuid();
    let config = json!({"test_final_archive_batch": "missing-artifact"});
    let config_hash = dependency_input_sha256(&config);
    let source_snapshot_hash: String = db::query!(
        "SELECT source_snapshot_sha256 FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {root_batch_id}"
    )
    .scalar()
    .await?
    .expect("root source snapshot hash");
    let actor_user_id = user.id as i64;
    db::query!(
        "INSERT INTO migration_batches (
             id, workspace_id, batch_kind, parent_batch_id, root_batch_id, source_system,
             import_lane, migration_mode, cutoff_date, operation_scope_type, operation_scope_key,
             functional_currency, timezone, status, source_snapshot_sha256, batch_config_json,
             batch_config_sha256, idempotency_key, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {final_batch_id}, {workspace_id}, 'final_archive', {root_batch_id}, {root_batch_id}, 'quickbooks_online',
             'file_export', 'full_history', '2026-11-30', 'archive_retention', 'missing-final-archive-test',
             'PHP', 'Asia/Manila', 'verified', {source_snapshot_hash}, {config},
             {config_hash}, 'verify-final-missing-archive-batch', {correlation_id}, 'user', {actor_user_id}
         )"
    )
    .insert()
    .await?;

    let final_verification = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_final_cutover(workspace_id, final_batch_id, user.id as i64).await
        },
    )
    .await?;
    assert_eq!(final_verification.overall_result, "unresolved");
    assert_eq!(final_verification.batch_status, "verified");
    assert_eq!(final_verification.critical_count, 5);
    let inventory_exceptions: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_exceptions
         WHERE workspace_id = {workspace_id}
           AND verification_report_id = {final_verification.verification_report_id}
           AND reason_code = 'final_archive_inventory_incomplete'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(inventory_exceptions, 0);
    let operation_state: (String, i32) = db::query!(
        "SELECT status, attempt_count FROM migration_operations
         WHERE workspace_id = {workspace_id} AND id = {final_verification.operation_id}"
    )
    .select_as()
    .await?
    .into_iter()
    .next()
    .expect("final verification operation state");
    assert_eq!(operation_state, ("failed".to_string(), 1));

    copy_root_archive_artifact(workspace_id, root_batch_id, final_batch_id, &user).await?;
    let retry = verify_final_cutover(workspace_id, final_batch_id, &user).await?;
    assert_eq!(retry.operation_id, final_verification.operation_id);
    assert_ne!(retry.verification_report_id, final_verification.verification_report_id);
    assert_eq!(retry.overall_result, "unresolved");
    assert_eq!(retry.batch_status, "verified");
    let retry_operation_state: (String, i32) = db::query!(
        "SELECT status, attempt_count FROM migration_operations
         WHERE workspace_id = {workspace_id} AND id = {final_verification.operation_id}"
    )
    .select_as()
    .await?
    .into_iter()
    .next()
    .expect("retried final verification operation state");
    assert_eq!(retry_operation_state, ("failed".to_string(), 2));
    let cutover_ready_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_batches
         WHERE workspace_id = {workspace_id}
           AND root_batch_id = {root_batch_id}
           AND status IN ('cutover_ready', 'cutover_committed')"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(cutover_ready_count, 0);
    Ok(())
}
