use std::io::{Cursor, Write};

use app::migration::bank_staging::{BankStagingResult, BankTransactionStagingService};
use app::migration::journal_history::{JournalHistoryCommitResult, MigrationJournalHistoryService};
use app::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use app::migration::reference_data::ReferenceDataApplicationService;
use app::migration::remediation::{
    CorrectiveRemediationCommitInput, CorrectiveRemediationCreateInput, MigrationRemediationService,
    TerminalRemediationInput,
};
use app::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
use app::migration::verification::{MigrationVerificationService, VerificationRunResult};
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

#[path = "support/external_database.rs"]
mod external_database;

async fn external_remediation_app() -> laravel::Result<(Application, String)> {
    external_database::migrated_app("migration_remediation_external").await
}

async fn cleanup_external_remediation_database(database: String) -> laravel::Result<()> {
    external_database::drop_database(database).await
}

async fn create_user(email: &str) -> User {
    let password = Password::from("MigrationRemediation!2026");
    create!(User {
        name: "Migration Remediation Tester",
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

fn journal_csv() -> &'static str {
    concat!(
        "date,transaction_type,transaction_id,memo,account,debit,credit,vendor,tax_code,class,location,status,reversal_of\n",
        "2026-11-01,Journal,T-1,Opening,Cash on Hand,100.12345678,,,,,,posted,\n",
        "2026-11-01,Journal,T-1,Opening,Sales Revenue - Vatable,,100.12345678,,,,,posted,\n"
    )
}

fn bank_csv() -> &'static str {
    concat!(
        "transaction_id,date,description,amount,reference,payee,account,currency\n",
        "BTXN-000001,2026-11-01,Customer deposit,100.12345678,QBREF-20261101-A,Customer Co,Cash on Hand,php\n"
    )
}

fn journal_fixture_zip() -> Vec<u8> {
    zip_files(vec![
        ("Accounts.csv", accounts_csv().as_bytes().to_vec()),
        ("Journal.csv", journal_csv().as_bytes().to_vec()),
    ])
}

fn bank_fixture_zip() -> Vec<u8> {
    zip_files(vec![
        ("Accounts.csv", accounts_csv().as_bytes().to_vec()),
        ("Bank.csv", bank_csv().as_bytes().to_vec()),
    ])
}

async fn import_bytes(
    workspace_id: Uuid,
    user: &User,
    key: &str,
    bytes: Vec<u8>,
    filename: &str,
) -> laravel::Result<Uuid> {
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id: user.id as i64,
        filename: filename.to_string(),
        content_type: Some("application/zip".to_string()),
        bytes,
        idempotency_key: key.to_string(),
        migration_mode: "full_history".to_string(),
        cutoff_date: Date::new(2026, 11, 30).expect("date"),
        source_product_region: None,
    };
    let workspace_role = WorkspaceRole::Owner;
    let actor_user_id = user.id as i64;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), workspace_role, async move |_ctx| {
        MigrationSnapshotImportService::import(input).await
    })
    .await?;
    Ok(result.batch_id)
}

async fn generate(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<()> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationMappingReviewService::generate_proposals(workspace_id, batch_id, user.id as i64).await
        },
    )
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
) -> laravel::Result<(Uuid, Uuid)> {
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
        resolution_reason: Some("corrective-remediation test approval".to_string()),
        accountant_note: None,
        decision_evidence_json: evidence,
        idempotency_key: format!("remediation-signoff-{mapping_id}-{version}"),
    };
    let result = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationMappingReviewService::signoff(input).await,
    )
    .await?;
    Ok((result.mapping_id, result.decision_id))
}

async fn corrective_account_signoff(
    workspace_id: Uuid,
    user: &User,
    account_number: &str,
    parent_batch_id: Uuid,
    report_id: Uuid,
) -> laravel::Result<(Uuid, Uuid)> {
    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = 'account'
           AND dependency_input_json ->> 'account_number' = {account_number}
           AND status = 'approved'
         ORDER BY mapping_version DESC, created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("current approved account mapping");
    let target: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}")
            .scalar()
            .await?
            .expect("corrective account target");
    signoff(
        workspace_id,
        user,
        mapping_id,
        "reuse_existing",
        Some("account".to_string()),
        Some(target),
        Some(json!({"corrective_remediation": {
            "parent_batch_id": parent_batch_id,
            "remediates_verification_report_id": report_id,
        }})),
    )
    .await
}

async fn mapping_ids_for_dependency(
    workspace_id: Uuid,
    subject_type: &str,
    dependency_key: &str,
    dependency_value: &str,
) -> laravel::Result<Vec<Uuid>> {
    db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND dependency_input_json ->> {dependency_key} = {dependency_value}
         ORDER BY root_batch_id, mapping_version, created_at, id"
    )
    .select_as()
    .await
}

async fn mapping_ids_for_subject_key(
    workspace_id: Uuid,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<Vec<Uuid>> {
    db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = {subject_type}
           AND subject_key = {subject_key}
         ORDER BY root_batch_id, mapping_version, created_at, id"
    )
    .select_as()
    .await
}

async fn approve_fixture_mappings(workspace_id: Uuid, user: &User) -> laravel::Result<()> {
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
        for mapping in
            mapping_ids_for_dependency(workspace_id, "financial_account", "ledger_account_key", account_number).await?
        {
            signoff(workspace_id, user, mapping, "create_new", None, None, None).await?;
        }
    }
    for currency_mapping in mapping_ids_for_subject_key(workspace_id, "currency", "currency:PHP").await? {
        signoff(workspace_id, user, currency_mapping, "create_new", None, None, None).await?;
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

async fn validate_precommit(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<VerificationRunResult> {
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

async fn verify_postcommit(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<VerificationRunResult> {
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

async fn commit_journal(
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

async fn stage_bank(workspace_id: Uuid, batch_id: Uuid, user: &User) -> laravel::Result<BankStagingResult> {
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| BankTransactionStagingService::stage(workspace_id, batch_id, user.id as i64).await,
    )
    .await
}

async fn create_corrective(
    workspace_id: Uuid,
    parent_batch_id: Uuid,
    report_id: Uuid,
    user: &User,
    journal_group_keys: Vec<String>,
    bank_object_identity_ids: Vec<Uuid>,
    mapping_decision_ids: Vec<Uuid>,
) -> laravel::Result<app::migration::remediation::CorrectiveRemediationCreateResult> {
    let input = CorrectiveRemediationCreateInput {
        workspace_id,
        parent_batch_id,
        remediates_verification_report_id: report_id,
        actor_user_id: user.id as i64,
        journal_group_keys,
        bank_object_identity_ids,
        mapping_decision_ids,
    };
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationRemediationService::create_corrective_batch(input).await,
    )
    .await
}

async fn commit_corrective(
    workspace_id: Uuid,
    corrective_batch_id: Uuid,
    user: &User,
) -> laravel::Result<app::migration::remediation::CorrectiveRemediationCommitResult> {
    let input = CorrectiveRemediationCommitInput {
        workspace_id,
        corrective_batch_id,
        actor_user_id: user.id as i64,
    };
    with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| MigrationRemediationService::commit_corrective_batch(input).await,
    )
    .await
}

async fn verify_remediated(
    workspace_id: Uuid,
    parent_batch_id: Uuid,
    corrective_batch_id: Uuid,
    remediates_report_id: Uuid,
    user: &User,
) -> laravel::Result<VerificationRunResult> {
    let actor_user_id = user.id as i64;
    with_workspace_context(
        workspace_id,
        Some(actor_user_id),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_remediated_post_commit(
                workspace_id,
                parent_batch_id,
                corrective_batch_id,
                remediates_report_id,
                actor_user_id,
            )
            .await
        },
    )
    .await
}

async fn reject_terminal_remediation(
    workspace_id: Uuid,
    parent_batch_id: Uuid,
    report_id: Uuid,
    user: &User,
    role: WorkspaceRole,
    terminal_status: &str,
    reason: &str,
) -> laravel::Result<app::migration::remediation::TerminalRemediationResult> {
    let input = TerminalRemediationInput {
        workspace_id,
        parent_batch_id,
        remediates_verification_report_id: report_id,
        terminal_status: terminal_status.to_string(),
        reason: reason.to_string(),
        actor_user_id: user.id as i64,
    };
    with_workspace_context(workspace_id, Some(user.id as i64), role, async move |_ctx| {
        MigrationRemediationService::reject_terminal_remediation(input).await
    })
    .await
}

async fn prepare_committed_journal_batch(app: &Application, slug: &str) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        journal_fixture_zip(),
        "journal.zip",
    )
    .await?;
    generate(workspace_id, batch_id, &user).await?;
    approve_fixture_mappings(workspace_id, &user).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    commit_journal(workspace_id, batch_id, &user).await?;
    transition_batch(workspace_id, batch_id, "committed").await?;
    Ok((workspace_id, user, batch_id))
}

async fn prepare_verified_journal_batch(app: &Application, slug: &str) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user, batch_id) = prepare_committed_journal_batch(app, slug).await?;
    let verification = verify_postcommit(workspace_id, batch_id, &user).await?;
    assert_eq!(verification.overall_result, "passed");
    assert_eq!(verification.batch_status, "verified");
    Ok((workspace_id, user, batch_id))
}

async fn prepare_committed_bank_batch(app: &Application, slug: &str) -> laravel::Result<(Uuid, User, Uuid)> {
    let (workspace_id, user) = workspace(app, slug).await;
    let batch_id = import_bytes(
        workspace_id,
        &user,
        &format!("{slug}-import"),
        bank_fixture_zip(),
        "bank.zip",
    )
    .await?;
    generate(workspace_id, batch_id, &user).await?;
    approve_fixture_mappings(workspace_id, &user).await?;
    let precommit = validate_precommit(workspace_id, batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    transition_batch(workspace_id, batch_id, "committing").await?;
    apply_reference_data(workspace_id, batch_id, &user).await?;
    stage_bank(workspace_id, batch_id, &user).await?;
    transition_batch(workspace_id, batch_id, "committed").await?;
    Ok((workspace_id, user, batch_id))
}

#[laravel::test]
async fn corrective_journal_remediation_reverses_reposts_and_root_chain_passes_with_remediation(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) = prepare_committed_journal_batch(&app, "remediate-journal").await?;
    let original: (Uuid, String, String) = db::query!(
        "SELECT id, entry_number, status FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .select_one_as()
    .await?
    .expect("original import journal");
    let original_id = original.0;
    let original_entry_number = original.1;
    let original_line_before: Option<(String, String)> = db::query!(
        "SELECT debit::text, credit::text FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {original_id} ORDER BY line_number ASC LIMIT 1"
    )
    .select_one_as()
    .await?;
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");
    assert_eq!(failed.batch_status, "remediation_required");
    let failed_report_id = failed.verification_report_id;
    let (_corrected_mapping_id, corrective_decision_id) =
        corrective_account_signoff(workspace_id, &user, "10100", parent_batch_id, failed_report_id).await?;

    let created = create_corrective(
        workspace_id,
        parent_batch_id,
        failed_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        vec![corrective_decision_id],
    )
    .await?;
    assert_eq!(created.corrective_status, "mapping_review");
    assert_eq!(created.parent_status, "remediating");
    assert!(created.copied_object_count >= 2);
    let replay_create = create_corrective(
        workspace_id,
        parent_batch_id,
        failed_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        vec![corrective_decision_id],
    )
    .await?;
    assert!(replay_create.idempotent_replay);
    assert_eq!(replay_create.corrective_batch_id, created.corrective_batch_id);

    let corrective_precommit = validate_precommit(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(corrective_precommit.overall_result, "passed");
    let committed = commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(committed.remediated_journal_group_count, 1);
    assert!(committed.journal_operation_id.is_some());
    assert!(committed.mapping_operation_id.is_some());
    assert_eq!(committed.validated_mapping_decision_count, 1);
    let commit_replay = commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
    assert!(commit_replay.idempotent_replay);
    assert_eq!(commit_replay.journal_operation_id, committed.journal_operation_id);

    let original_after: (String, Option<Uuid>, Option<String>) = db::query!(
        "SELECT status, reversed_by_journal_id, amendment_reason FROM journal_headers
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .select_one_as()
    .await?
    .expect("original after remediation");
    assert_eq!(original_after.0, "posted");
    assert!(original_after.1.is_some());
    let original_line_after: Option<(String, String)> = db::query!(
        "SELECT debit::text, credit::text FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {original_id} ORDER BY line_number ASC LIMIT 1"
    )
    .select_one_as()
    .await?;
    assert_eq!(
        original_line_after, original_line_before,
        "original corrupted journal lines must remain immutable"
    );

    let reversal_id = original_after.1.expect("reversal id");
    let reversal_inverse_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM journal_lines original_lines
         JOIN journal_lines reversal_lines
           ON reversal_lines.workspace_id = original_lines.workspace_id
          AND reversal_lines.line_number = original_lines.line_number
         WHERE original_lines.workspace_id = {workspace_id}
           AND original_lines.journal_header_id = {original_id}
           AND reversal_lines.journal_header_id = {reversal_id}
           AND original_lines.debit = reversal_lines.credit
           AND original_lines.credit = reversal_lines.debit"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(reversal_inverse_count, 2);
    let replacement_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM journal_headers
         WHERE workspace_id = {workspace_id}
           AND source = 'import'
           AND transaction_type = 'journal'
           AND id <> {original_id}
           AND id <> {reversal_id}
           AND entry_number <> {original_entry_number}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(replacement_count, 1);

    let child_verification = verify_postcommit(workspace_id, created.corrective_batch_id, &user).await?;
    let child_exception_reasons: Vec<String> = db::query!(
        "SELECT reason_code || ': ' || owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {child_verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert_eq!(
        child_verification.overall_result, "passed",
        "child verification exceptions: {child_exception_reasons:?}"
    );
    assert_eq!(child_verification.batch_status, "verified");

    let parent_verification = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_remediated_post_commit(
                workspace_id,
                parent_batch_id,
                created.corrective_batch_id,
                failed_report_id,
                user.id as i64,
            )
            .await
        },
    )
    .await?;
    assert_eq!(parent_verification.overall_result, "passed_with_remediation");
    assert_eq!(parent_verification.batch_status, "verified");
    let parent_replay = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_remediated_post_commit(
                workspace_id,
                parent_batch_id,
                created.corrective_batch_id,
                failed_report_id,
                user.id as i64,
            )
            .await
        },
    )
    .await?;
    assert!(parent_replay.idempotent_replay);
    assert_eq!(
        parent_replay.verification_report_id,
        parent_verification.verification_report_id
    );

    let provenance: (String, Option<Uuid>, Option<Uuid>) = db::query!(
        "SELECT overall_result, corrective_remediation_batch_id, remediates_verification_report_id
         FROM migration_verification_reports
         WHERE workspace_id = {workspace_id} AND id = {parent_verification.verification_report_id}"
    )
    .select_one_as()
    .await?
    .expect("parent verification provenance");
    assert_eq!(provenance.0, "passed_with_remediation");
    assert_eq!(provenance.1, Some(created.corrective_batch_id));
    assert_eq!(provenance.2, Some(failed_report_id));
    let plain_post_commit = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_post_commit(workspace_id, parent_batch_id, user.id as i64).await
        },
    )
    .await;
    assert!(
        plain_post_commit.is_err(),
        "plain passed verification must be unavailable once corrective lineage exists"
    );
    let late_commit_replay = commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
    assert!(late_commit_replay.idempotent_replay);
    assert_eq!(late_commit_replay.corrective_status, "committed");
    assert_eq!(late_commit_replay.journal_operation_id, committed.journal_operation_id);
    let late_create_replay = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationRemediationService::create_corrective_batch(CorrectiveRemediationCreateInput {
                workspace_id,
                parent_batch_id,
                remediates_verification_report_id: failed_report_id,
                actor_user_id: user.id as i64,
                journal_group_keys: vec!["T-1".to_string()],
                bank_object_identity_ids: Vec::new(),
                mapping_decision_ids: vec![corrective_decision_id],
            })
            .await
        },
    )
    .await?;
    assert!(late_create_replay.idempotent_replay);
    assert_eq!(late_create_replay.parent_status, "remediating");
    assert_eq!(late_create_replay.corrective_status, "mapping_review");
    assert_eq!(late_create_replay.copied_object_count, created.copied_object_count);
    assert_eq!(late_create_replay.copied_artifact_count, created.copied_artifact_count);
    let failed_report_still: String = db::query!(
        "SELECT overall_result FROM migration_verification_reports
         WHERE workspace_id = {workspace_id} AND id = {failed_report_id}"
    )
    .scalar()
    .await?
    .expect("failed report immutable");
    assert_eq!(failed_report_still, "failed");
    Ok(())
}

#[laravel::test]
async fn corrective_bank_remediation_rejects_replaces_and_preserves_exact_lineage(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) = prepare_committed_bank_batch(&app, "remediate-bank").await?;
    let bank_object_identity_id: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND batch_id = {parent_batch_id} AND source_object_type = 'bank_transaction'
         ORDER BY object_identity_id LIMIT 1"
    )
    .scalar()
    .await?
    .expect("bank object identity");
    let original_item_id: Uuid = db::query!(
        "SELECT ingestion_item_id FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {bank_object_identity_id}
           AND target_type = 'ingestion_item'
           AND assertion_state = 'linked'
         ORDER BY link_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .flatten()
    .expect("original ingestion item");
    let _original_amount_before_corruption: String = db::query!(
        "SELECT amount::text FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .scalar()
    .await?
    .expect("original amount");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE ingestion_items SET amount = amount + 1
         WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let corrupted_original_amount: String = db::query!(
        "SELECT amount::text FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .scalar()
    .await?
    .expect("corrupted original amount");
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");

    let created = create_corrective(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &user,
        Vec::new(),
        vec![bank_object_identity_id],
        Vec::new(),
    )
    .await?;
    assert_eq!(created.copied_object_count, 1);
    let corrective_precommit = validate_precommit(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(corrective_precommit.overall_result, "passed");
    let committed = commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(committed.remediated_bank_object_count, 1);

    let original_state: (String, String, String, String) = db::query!(
        "SELECT review_state, commit_state, ingestion_state, amount::text
         FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .select_one_as()
    .await?
    .expect("original item state");
    assert_eq!(original_state.0, "rejected");
    assert_eq!(original_state.1, "commit_not_applicable");
    assert_eq!(original_state.2, "normalized");
    assert_eq!(
        original_state.3, corrupted_original_amount,
        "rejected original item state transition must not rewrite amount evidence"
    );
    let active_replacement_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_target_links links
         WHERE links.workspace_id = {workspace_id}
           AND links.object_identity_id = {bank_object_identity_id}
           AND links.target_type = 'ingestion_item'
           AND links.link_kind = 'ownership'
           AND links.assertion_state = 'linked'
           AND links.ingestion_item_id IS DISTINCT FROM {original_item_id}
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
    assert_eq!(
        active_replacement_count, 1,
        "exactly one active replacement ownership chain head"
    );
    let replacement_item_id: Uuid = db::query!(
        "SELECT links.ingestion_item_id
         FROM migration_target_links links
         WHERE links.workspace_id = {workspace_id}
           AND links.object_identity_id = {bank_object_identity_id}
           AND links.target_type = 'ingestion_item'
           AND links.link_kind = 'ownership'
           AND links.assertion_state = 'linked'
           AND links.ingestion_item_id IS DISTINCT FROM {original_item_id}
         ORDER BY links.link_version DESC, links.id ASC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("active replacement ingestion item");
    let replacement_duplicate_state: Option<(bool, String)> = db::query!(
        "SELECT (duplicate_metadata ->> 'duplicate_detected')::boolean AS duplicate_detected, review_state
         FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {replacement_item_id}"
    )
    .select_one_as()
    .await?;
    assert_eq!(
        replacement_duplicate_state,
        Some((false, "unreviewed".to_string())),
        "the intentionally superseded rejected original must not make the corrective replacement look like an unresolved duplicate"
    );
    let original_retraction_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint
         FROM migration_target_links links
         WHERE links.workspace_id = {workspace_id}
           AND links.object_identity_id = {bank_object_identity_id}
           AND links.target_type = 'ingestion_item'
           AND links.link_kind = 'ownership'
           AND links.assertion_state = 'retracted_error'
           AND links.ingestion_item_id = {original_item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        original_retraction_count, 1,
        "original ownership is retracted append-only"
    );

    let child_verification = verify_postcommit(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(child_verification.overall_result, "passed");
    let parent_verification = with_workspace_context(
        workspace_id,
        Some(user.id as i64),
        WorkspaceRole::Owner,
        async move |_ctx| {
            MigrationVerificationService::verify_remediated_post_commit(
                workspace_id,
                parent_batch_id,
                created.corrective_batch_id,
                failed.verification_report_id,
                user.id as i64,
            )
            .await
        },
    )
    .await?;
    assert_eq!(parent_verification.overall_result, "passed_with_remediation");
    assert_eq!(parent_verification.batch_status, "verified");
    Ok(())
}

#[laravel::test]
async fn corrective_bank_remediation_committed_statement_effect_fails_closed_without_mutation(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) = prepare_committed_bank_batch(&app, "remediate-bank-committed").await?;
    let bank_object_identity_id: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND batch_id = {parent_batch_id} AND source_object_type = 'bank_transaction'
         ORDER BY object_identity_id LIMIT 1"
    )
    .scalar()
    .await?
    .expect("bank object identity");
    let original_item_id: Uuid = db::query!(
        "SELECT ingestion_item_id FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {bank_object_identity_id}
           AND target_type = 'ingestion_item'
           AND assertion_state = 'linked'
         ORDER BY link_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .flatten()
    .expect("original ingestion item");
    let before: (String, String, String) = db::query!(
        "SELECT review_state, commit_state, amount::text FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .select_one_as()
    .await?
    .expect("original committed item before corruption");
    db::query!("SET session_replication_role = replica").statement().await?;
    let committed_statement_line_id = str::uuid();
    let committed_reconciliation_id = str::uuid();
    db::query!(
        "UPDATE ingestion_items
         SET amount = amount + 1, commit_state = 'statement_line_committed',
             committed_statement_line_id = {committed_statement_line_id},
             committed_reconciliation_id = {committed_reconciliation_id}
         WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");
    let created = create_corrective(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &user,
        Vec::new(),
        vec![bank_object_identity_id],
        Vec::new(),
    )
    .await?;
    let precommit = validate_precommit(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    let err = commit_corrective(workspace_id, created.corrective_batch_id, &user)
        .await
        .expect_err("committed statement-line effects must not be directly remediated");
    assert!(
        err.to_string()
            .contains("outside the supported uncommitted remediation path")
    );
    let after: (String, String, String) = db::query!(
        "SELECT review_state, commit_state, amount::text FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .select_one_as()
    .await?
    .expect("original committed item after failed remediation");
    assert_eq!(after.0, before.0, "failed remediation must not change review state");
    assert_eq!(after.1, "statement_line_committed");
    assert_eq!(
        after.2, "101.12345678",
        "failed remediation must not rewrite corrupted amount evidence"
    );
    let child_status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {created.corrective_batch_id}"
    )
    .scalar()
    .await?
    .expect("corrective child status");
    assert_eq!(
        child_status, "ready_for_commit",
        "failed corrective commit must roll back committing state"
    );
    let parent_status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("parent status");
    assert_eq!(parent_status, "remediating");
    Ok(())
}

#[laravel::test]
async fn corrective_remediation_parent_state_and_input_truthfulness_fail_closed(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) = prepare_verified_journal_batch(&app, "remediate-truth").await?;
    let verified_report_id: Uuid = db::query!(
        "SELECT id FROM migration_verification_reports
         WHERE workspace_id = {workspace_id} AND batch_id = {parent_batch_id}
           AND verification_type = 'post_commit_verification' AND overall_result = 'passed'"
    )
    .scalar()
    .await?
    .expect("passed parent report");
    let err = create_corrective(
        workspace_id,
        parent_batch_id,
        verified_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        Vec::new(),
    )
    .await
    .expect_err("passed batch must not enter corrective remediation");
    assert!(err.to_string().contains("failed or unresolved post-commit report"));

    let (workspace_id, user, parent_batch_id) = prepare_committed_journal_batch(&app, "remediate-truth-failed").await?;
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND source = 'import'"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.batch_status, "remediation_required");
    let missing_group = create_corrective(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &user,
        vec!["MISSING-GROUP".to_string()],
        Vec::new(),
        Vec::new(),
    )
    .await
    .expect_err("unknown corrective journal group must fail closed");
    assert!(missing_group.to_string().contains("MISSING-GROUP"));
    let parent_status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("parent status");
    assert_eq!(
        parent_status, "remediation_required",
        "failed child creation must roll back parent remediating state"
    );

    let original_decision_id: Uuid = db::query!(
        "SELECT decisions.id
         FROM migration_mapping_decisions decisions
         JOIN migration_mappings mappings
           ON mappings.workspace_id = decisions.workspace_id
          AND mappings.id = decisions.mapping_id
         WHERE decisions.workspace_id = {workspace_id}
           AND mappings.subject_type = 'account'
           AND mappings.dependency_input_json ->> 'account_number' = '10100'
         ORDER BY decisions.mapping_version ASC, decisions.created_at ASC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original mapping decision");
    let noncorrective = create_corrective(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &user,
        Vec::new(),
        Vec::new(),
        vec![original_decision_id],
    )
    .await?;
    let noncorrective_precommit = validate_precommit(workspace_id, noncorrective.corrective_batch_id, &user).await?;
    assert_eq!(noncorrective_precommit.overall_result, "passed");
    let err = commit_corrective(workspace_id, noncorrective.corrective_batch_id, &user)
        .await
        .expect_err("the original non-corrective mapping decision must not satisfy remediation");
    assert!(
        err.to_string()
            .contains("immutably bound to the remediated parent batch")
    );
    Ok(())
}

#[laravel::test]
async fn corrective_journal_remediation_external_database_end_to_end() -> laravel::Result<()> {
    let (app, database) = external_remediation_app().await?;
    let scoped_app = app.clone();
    let result = scoped_app
        .scope(async move || {
            let (workspace_id, user, parent_batch_id) =
                prepare_committed_journal_batch(&app, "remediate-external").await?;
            db::query!("SET session_replication_role = replica").statement().await?;
            db::query!(
                "UPDATE journal_headers SET entry_date = '2026-12-01'
                 WHERE workspace_id = {workspace_id} AND source = 'import'"
            )
            .statement()
            .await?;
            db::query!("SET session_replication_role = origin").statement().await?;
            let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
            assert_eq!(failed.overall_result, "failed");
            let created = create_corrective(
                workspace_id,
                parent_batch_id,
                failed.verification_report_id,
                &user,
                vec!["T-1".to_string()],
                Vec::new(),
                Vec::new(),
            )
            .await?;
            let precommit = validate_precommit(workspace_id, created.corrective_batch_id, &user).await?;
            assert_eq!(precommit.overall_result, "passed");
            commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
            let child = verify_postcommit(workspace_id, created.corrective_batch_id, &user).await?;
            assert_eq!(child.overall_result, "passed");
            let parent = with_workspace_context(
                workspace_id,
                Some(user.id as i64),
                WorkspaceRole::Owner,
                async move |_ctx| {
                    MigrationVerificationService::verify_remediated_post_commit(
                        workspace_id,
                        parent_batch_id,
                        created.corrective_batch_id,
                        failed.verification_report_id,
                        user.id as i64,
                    )
                    .await
                },
            )
            .await?;
            assert_eq!(parent.overall_result, "passed_with_remediation");
            Ok(())
        })
        .await;
    let cleanup = cleanup_external_remediation_database(database).await;
    result.and(cleanup)
}

#[laravel::test]
async fn reviewer_corrective_journal_replacement_uses_corrected_mapping_not_stale_links(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_journal_batch(&app, "reviewer-corrected-mapping").await?;
    let original: (Uuid,) = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .select_one_as()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original.0}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");
    let failed_report_id = failed.verification_report_id;

    let mapping_id: Uuid = db::query!(
        "SELECT id FROM migration_mappings
         WHERE workspace_id = {workspace_id}
           AND subject_type = 'account'
           AND dependency_input_json ->> 'account_number' = '10100'
           AND status = 'approved'
         ORDER BY mapping_version DESC, created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("approved cash account mapping");
    let corrected_target: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10200'")
            .scalar()
            .await?
            .expect("cash-in-bank corrective target");
    let (_corrected_mapping_id, corrective_decision_id) = signoff(
        workspace_id,
        &user,
        mapping_id,
        "reuse_existing",
        Some("account".to_string()),
        Some(corrected_target),
        Some(json!({"corrective_remediation": {
            "parent_batch_id": parent_batch_id,
            "remediates_verification_report_id": failed_report_id,
        }})),
    )
    .await?;

    let created = create_corrective(
        workspace_id,
        parent_batch_id,
        failed_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        vec![corrective_decision_id],
    )
    .await?;
    let precommit = validate_precommit(workspace_id, created.corrective_batch_id, &user).await?;
    assert_eq!(precommit.overall_result, "passed");
    let committed = commit_corrective(workspace_id, created.corrective_batch_id, &user).await?;
    assert!(committed.journal_operation_id.is_some());

    let replacement_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id}
           AND source = 'import'
           AND transaction_type = 'journal'
           AND reverses_journal_id IS NULL
           AND id <> {original.0}
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("replacement import journal");
    let replacement_account_ids: Vec<Uuid> = db::query!(
        "SELECT account_id FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {replacement_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    assert!(
        replacement_account_ids.contains(&corrected_target),
        "replacement journal must be materially corrected to the newly approved account target"
    );

    Ok(())
}

#[laravel::test]
async fn reviewer_second_corrective_bank_remediation_can_replace_a_defective_replacement(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_bank_batch(&app, "reviewer-bank-second-remediation").await?;
    let bank_object_identity_id: Uuid = db::query!(
        "SELECT object_identity_id FROM migration_objects
         WHERE workspace_id = {workspace_id} AND batch_id = {parent_batch_id} AND source_object_type = 'bank_transaction'
         ORDER BY object_identity_id LIMIT 1"
    )
    .scalar()
    .await?
    .expect("bank object identity");
    let original_item_id: Uuid = db::query!(
        "SELECT ingestion_item_id FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {bank_object_identity_id}
           AND target_type = 'ingestion_item'
           AND assertion_state = 'linked'
         ORDER BY link_version DESC LIMIT 1"
    )
    .scalar()
    .await?
    .flatten()
    .expect("original ingestion item");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE ingestion_items SET amount = amount + 1
         WHERE workspace_id = {workspace_id} AND id = {original_item_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let first_failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(first_failed.overall_result, "failed");

    let first_child = create_corrective(
        workspace_id,
        parent_batch_id,
        first_failed.verification_report_id,
        &user,
        Vec::new(),
        vec![bank_object_identity_id],
        Vec::new(),
    )
    .await?;
    let first_precommit = validate_precommit(workspace_id, first_child.corrective_batch_id, &user).await?;
    assert_eq!(first_precommit.overall_result, "passed");
    commit_corrective(workspace_id, first_child.corrective_batch_id, &user).await?;
    let first_replacement_item_id: Uuid = db::query!(
        "SELECT links.ingestion_item_id
         FROM migration_target_links links
         WHERE links.workspace_id = {workspace_id}
           AND links.object_identity_id = {bank_object_identity_id}
           AND links.target_type = 'ingestion_item'
           AND links.link_kind = 'ownership'
           AND links.assertion_state = 'linked'
           AND links.ingestion_item_id IS DISTINCT FROM {original_item_id}
         ORDER BY links.link_version DESC, links.id ASC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("first replacement ingestion item");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE ingestion_items SET amount = amount + 1
         WHERE workspace_id = {workspace_id} AND id = {first_replacement_item_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let child_failed = verify_postcommit(workspace_id, first_child.corrective_batch_id, &user).await?;
    assert_eq!(child_failed.overall_result, "failed");
    assert_eq!(child_failed.batch_status, "remediation_required");

    let second_child = create_corrective(
        workspace_id,
        first_child.corrective_batch_id,
        child_failed.verification_report_id,
        &user,
        Vec::new(),
        vec![bank_object_identity_id],
        Vec::new(),
    )
    .await?;
    let second_precommit = validate_precommit(workspace_id, second_child.corrective_batch_id, &user).await?;
    assert_eq!(second_precommit.overall_result, "passed");
    commit_corrective(workspace_id, second_child.corrective_batch_id, &user)
        .await
        .expect("nested corrective remediation must be able to replace a defective bank replacement");
    let second_replacement: (Uuid, String, String) = db::query!(
        "SELECT id, review_state, duplicate_metadata ->> 'duplicate_detected'
         FROM ingestion_items
         WHERE workspace_id = {workspace_id}
           AND id <> {original_item_id}
           AND id <> {first_replacement_item_id}
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?
    .expect("second replacement ingestion item");
    assert_eq!(second_replacement.1, "unreviewed");
    assert_eq!(second_replacement.2, "false");
    let second_verification = verify_postcommit(workspace_id, second_child.corrective_batch_id, &user).await?;
    let exception_reasons: Vec<String> = db::query!(
        "SELECT reason_code || ':' || owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {second_verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert_eq!(
        second_verification.overall_result, "passed",
        "a nested corrective bank chain must verify after replacing the defective replacement; exceptions: {exception_reasons:?}"
    );
    let first_reverification = verify_remediated(
        workspace_id,
        first_child.corrective_batch_id,
        second_child.corrective_batch_id,
        child_failed.verification_report_id,
        &user,
    )
    .await?;
    assert_eq!(first_reverification.overall_result, "passed_with_remediation");
    assert_eq!(first_reverification.batch_status, "verified");
    let root_reverification = verify_remediated(
        workspace_id,
        parent_batch_id,
        first_child.corrective_batch_id,
        first_failed.verification_report_id,
        &user,
    )
    .await?;
    assert_eq!(root_reverification.overall_result, "passed_with_remediation");
    assert_eq!(root_reverification.batch_status, "verified");
    Ok(())
}

#[laravel::test]
async fn reviewer_second_corrective_journal_remediation_verifies_root_chain(app: Application) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_journal_batch(&app, "reviewer-journal-second-remediation").await?;
    let original_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let first_failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(first_failed.overall_result, "failed");

    let first_child = create_corrective(
        workspace_id,
        parent_batch_id,
        first_failed.verification_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        Vec::new(),
    )
    .await?;
    let first_precommit = validate_precommit(workspace_id, first_child.corrective_batch_id, &user).await?;
    assert_eq!(first_precommit.overall_result, "passed");
    commit_corrective(workspace_id, first_child.corrective_batch_id, &user).await?;
    let first_replacement_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id}
           AND source = 'import'
           AND transaction_type = 'journal'
           AND reverses_journal_id IS NULL
           AND id <> {original_id}
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("first replacement journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-02'
         WHERE workspace_id = {workspace_id} AND id = {first_replacement_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let child_failed = verify_postcommit(workspace_id, first_child.corrective_batch_id, &user).await?;
    assert_eq!(child_failed.overall_result, "failed");
    assert_eq!(child_failed.batch_status, "remediation_required");

    let second_child = create_corrective(
        workspace_id,
        first_child.corrective_batch_id,
        child_failed.verification_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        Vec::new(),
    )
    .await?;
    let second_precommit = validate_precommit(workspace_id, second_child.corrective_batch_id, &user).await?;
    assert_eq!(second_precommit.overall_result, "passed");
    commit_corrective(workspace_id, second_child.corrective_batch_id, &user).await?;
    let second_verification = verify_postcommit(workspace_id, second_child.corrective_batch_id, &user).await?;
    let exception_reasons: Vec<String> = db::query!(
        "SELECT reason_code || ':' || owner_explanation FROM migration_exceptions
         WHERE workspace_id = {workspace_id} AND verification_report_id = {second_verification.verification_report_id}
         ORDER BY reason_code, id"
    )
    .select_as()
    .await?;
    assert_eq!(
        second_verification.overall_result, "passed",
        "a nested corrective journal chain must verify after replacing the defective replacement; exceptions: {exception_reasons:?}"
    );
    let first_reverification = verify_remediated(
        workspace_id,
        first_child.corrective_batch_id,
        second_child.corrective_batch_id,
        child_failed.verification_report_id,
        &user,
    )
    .await?;
    assert_eq!(first_reverification.overall_result, "passed_with_remediation");
    assert_eq!(first_reverification.batch_status, "verified");
    let root_reverification = verify_remediated(
        workspace_id,
        parent_batch_id,
        first_child.corrective_batch_id,
        first_failed.verification_report_id,
        &user,
    )
    .await?;
    assert_eq!(root_reverification.overall_result, "passed_with_remediation");
    assert_eq!(root_reverification.batch_status, "verified");
    Ok(())
}

#[laravel::test]
async fn terminal_remediation_rejection_is_evidence_bound_idempotent_and_immutable(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_journal_batch(&app, "terminal-remediation-rejection").await?;
    let original_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");
    assert_eq!(failed.batch_status, "remediation_required");

    let accountant = create_user("terminal-remediation-accountant@example.com").await;
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {accountant.id}, 'accountant')"
    )
    .insert()
    .await?;
    let result = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &accountant,
        WorkspaceRole::Accountant,
        "quarantined",
        "source export is contradictory and cannot be corrected without replacing immutable evidence",
    )
    .await?;
    assert!(!result.idempotent_replay);
    assert_eq!(result.previous_status, "remediation_required");
    assert_eq!(result.terminal_status, "quarantined");
    assert_eq!(result.terminal_chain_effect, "blocking_unresolved");

    let batch_state: (String, Option<String>) = db::query!(
        "SELECT status, terminal_chain_effect FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .select_one_as()
    .await?
    .expect("terminal parent batch");
    assert_eq!(batch_state.0, "quarantined");
    assert_eq!(
        batch_state.1.as_deref().unwrap_or("blocking_unresolved"),
        "blocking_unresolved"
    );
    let exact_events: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM migration_batch_events
         WHERE workspace_id = {workspace_id}
           AND batch_id = {parent_batch_id}
           AND verification_report_id = {failed.verification_report_id}
           AND reason = 'source export is contradictory and cannot be corrected without replacing immutable evidence'
           AND metadata -> 'terminal_remediation_rejection' ->> 'capability' = 'accountant'
           AND metadata -> 'terminal_remediation_rejection' ->> 'terminal_status' = 'quarantined'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(exact_events, 3);

    let replay = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &accountant,
        WorkspaceRole::Accountant,
        "quarantined",
        "source export is contradictory and cannot be corrected without replacing immutable evidence",
    )
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.status_transition_event_id, result.status_transition_event_id);

    let conflicting = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &accountant,
        WorkspaceRole::Accountant,
        "failed",
        "different terminal disposition",
    )
    .await;
    assert!(conflicting.is_err());
    let unchanged: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("terminal status");
    assert_eq!(unchanged, "quarantined");
    Ok(())
}

#[laravel::test]
async fn terminal_remediation_rejection_requires_owner_or_accountant_capability(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_journal_batch(&app, "terminal-remediation-capability").await?;
    let original_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");

    let admin = create_user("terminal-remediation-admin@example.com").await;
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {admin.id}, 'admin')"
    )
    .insert()
    .await?;
    let rejected = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        failed.verification_report_id,
        &admin,
        WorkspaceRole::Admin,
        "failed",
        "administrative convenience is not accounting terminal-rejection capability",
    )
    .await;
    assert!(rejected.is_err());
    let status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("parent status");
    assert_eq!(status, "remediation_required");
    Ok(())
}

#[laravel::test]
async fn terminal_remediation_rejection_http_endpoint_executes_owner_rejection(
    app: Application,
) -> laravel::Result<()> {
    let slug = "terminal-remediation-http";
    let (workspace_id, user, parent_batch_id) = prepare_committed_journal_batch(&app, slug).await?;
    let original_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(failed.overall_result, "failed");

    let response = app
        .post(format!(
            "/w/{slug}/migration/batches/{parent_batch_id}/terminal-remediation-rejection"
        ))
        .acting_as(&user)
        .json(json!({
            "remediates_verification_report_id": failed.verification_report_id,
            "terminal_status": "failed",
            "reason": "owner determines correction is impossible from the available source evidence",
        }))
        .await;
    response.assert_status(201);
    assert_eq!(
        response.json()["terminal_remediation_rejection"]["terminal_status"].as_str(),
        Some("failed")
    );
    assert_eq!(
        response.json()["terminal_remediation_rejection"]["terminal_chain_effect"].as_str(),
        Some("blocking_unresolved")
    );
    let status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("parent status");
    assert_eq!(status, "failed");
    Ok(())
}

#[laravel::test]
async fn terminal_remediation_rejection_can_close_remediating_parent_after_terminal_child(
    app: Application,
) -> laravel::Result<()> {
    let (workspace_id, user, parent_batch_id) =
        prepare_committed_journal_batch(&app, "terminal-remediating-parent").await?;
    let original_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND source = 'import' ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("original import journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-01'
         WHERE workspace_id = {workspace_id} AND id = {original_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let parent_failed = verify_postcommit(workspace_id, parent_batch_id, &user).await?;
    assert_eq!(parent_failed.overall_result, "failed");

    let child = create_corrective(
        workspace_id,
        parent_batch_id,
        parent_failed.verification_report_id,
        &user,
        vec!["T-1".to_string()],
        Vec::new(),
        Vec::new(),
    )
    .await?;
    let child_precommit = validate_precommit(workspace_id, child.corrective_batch_id, &user).await?;
    assert_eq!(child_precommit.overall_result, "passed");
    commit_corrective(workspace_id, child.corrective_batch_id, &user).await?;
    let replacement_id: Uuid = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id}
           AND source = 'import'
           AND transaction_type = 'journal'
           AND reverses_journal_id IS NULL
           AND id <> {original_id}
         ORDER BY created_at DESC, id DESC
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("replacement journal");
    db::query!("SET session_replication_role = replica").statement().await?;
    db::query!(
        "UPDATE journal_headers SET entry_date = '2026-12-02'
         WHERE workspace_id = {workspace_id} AND id = {replacement_id}"
    )
    .statement()
    .await?;
    db::query!("SET session_replication_role = origin").statement().await?;
    let child_failed = verify_postcommit(workspace_id, child.corrective_batch_id, &user).await?;
    assert_eq!(child_failed.overall_result, "failed");
    assert_eq!(child_failed.batch_status, "remediation_required");
    let root_status: String = db::query!(
        "SELECT status FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {parent_batch_id}"
    )
    .scalar()
    .await?
    .expect("root status");
    assert_eq!(root_status, "remediating");

    let premature_root_rejection = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        parent_failed.verification_report_id,
        &user,
        WorkspaceRole::Owner,
        "failed",
        "cannot close the root while its corrective child is still nonterminal",
    )
    .await;
    assert!(premature_root_rejection.is_err());

    let child_terminal = reject_terminal_remediation(
        workspace_id,
        child.corrective_batch_id,
        child_failed.verification_report_id,
        &user,
        WorkspaceRole::Owner,
        "quarantined",
        "the defective corrective replacement cannot be corrected from contradictory source evidence",
    )
    .await?;
    assert_eq!(child_terminal.previous_status, "remediation_required");
    assert_eq!(child_terminal.terminal_status, "quarantined");

    let root_terminal = reject_terminal_remediation(
        workspace_id,
        parent_batch_id,
        parent_failed.verification_report_id,
        &user,
        WorkspaceRole::Owner,
        "failed",
        "the root migration chain cannot be corrected after terminal corrective failure",
    )
    .await?;
    assert_eq!(root_terminal.previous_status, "remediating");
    assert_eq!(root_terminal.terminal_status, "failed");
    let states: Vec<(Uuid, String)> = db::query!(
        "SELECT id, status FROM migration_batches
         WHERE workspace_id = {workspace_id}
           AND id IN ({parent_batch_id}, {child.corrective_batch_id})
         ORDER BY id"
    )
    .select_as()
    .await?;
    assert_eq!(states.len(), 2);
    assert!(
        states
            .iter()
            .all(|(_, status)| matches!(status.as_str(), "failed" | "quarantined"))
    );
    Ok(())
}
