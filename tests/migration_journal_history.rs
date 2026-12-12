use std::io::{Cursor, Write};

use app::accounting::period_close::PeriodCloseService;
use app::migration::dependency_input_sha256;
use app::migration::journal_history::{JournalHistoryCommitResult, MigrationJournalHistoryService};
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
use zip::write::SimpleFileOptions;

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

    let amounts: Vec<(String, String)> = db::query!(
        "SELECT debit::text, credit::text
         FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {journal_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    assert_eq!(
        amounts,
        vec![
            ("100.12345678".to_string(), "0.00000000".to_string()),
            ("0.00000000".to_string(), "100.12345678".to_string()),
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
    advance_to_committing(workspace_id, batch_id).await?;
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
            "rounding_policy": "Books exact scale-8 rounding policy",
        })),
    )
    .await?;
    advance_to_committing(workspace_id, batch_id).await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;

    let result = commit(workspace_id, batch_id, &user).await?;
    assert_eq!(result.journal_count, 1);
    let amounts: Vec<(String, String, String, String, String)> = db::query!(
        "SELECT debit::text, credit::text, foreign_debit::text, foreign_credit::text, exchange_rate::text
         FROM journal_lines
         WHERE workspace_id = {workspace_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    assert_eq!(
        amounts,
        vec![
            (
                "20.24691356".to_string(),
                "0.00000000".to_string(),
                "10.12345678".to_string(),
                "0.00000000".to_string(),
                "2.00000000".to_string(),
            ),
            (
                "0.00000000".to_string(),
                "20.24691356".to_string(),
                "0.00000000".to_string(),
                "10.12345678".to_string(),
                "2.00000000".to_string(),
            ),
        ]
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
