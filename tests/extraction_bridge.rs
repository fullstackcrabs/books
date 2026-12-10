use app::accounting::reconciliation::{
    ExtractedStatementLineDisposition, ExtractedStatementLineInput, ReconciliationService, StatementDocumentInput,
};
use app::ingestion::compatibility::CompatibilityService;
use app::ingestion::{
    CommitState, IngestionActor, IngestionService, IngestionTargetKind, ItemDedupeHashInput, SourceChannel,
    item_dedupe_hash,
};
use app::jobs::{NormalizeStatementExtractionJob, recover_completed_extraction_bridges};
use app::models::{User, WorkspaceRole};
use app::statement_reading::extraction::{
    AccountInfo, Balances, Check, Classification, Confidence, DocumentType, ExtractedLine, ExtractionPage,
    ExtractionSource, ExtractionStatus, Period, Severity, StatementExtraction,
};
use app::tenancy::{with_admin_context, with_workspace_context};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::{Value, json};
use std::future::Future;

use sha2::{Digest, Sha256};

async fn create_user(email: &str) -> User {
    let password = Password::from("ExtractionBridge!2026");
    create!(User {
        name: "Extraction Bridge Owner",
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

async fn financial_account(workspace_id: Uuid, user_id: i64, currency: &str) -> Uuid {
    financial_account_on_ledger(workspace_id, user_id, currency, "10200").await
}

async fn financial_account_on_ledger(workspace_id: Uuid, user_id: i64, currency: &str, account_number: &str) -> Uuid {
    let account_number = account_number.to_string();
    let ledger_account: Uuid =
        with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = {account_number}"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("ledger account missing"))
        })
        .await
        .expect("ledger account");
    let id = str::uuid();
    let currency = currency.to_string();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
             VALUES ({id}, {workspace_id}, {ledger_account}, 'Bridge Bank', 'bank', {currency})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
    .expect("financial account");
    id
}

async fn reconciliation(workspace_id: Uuid, user_id: i64, financial_account_id: Uuid) -> Uuid {
    let id = str::uuid();
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO reconciliations
             (id, workspace_id, financial_account_id, statement_start_date, statement_end_date, statement_ending_balance)
             VALUES ({id}, {workspace_id}, {financial_account_id}, '2025-11-01', '2025-11-30', 0)"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
    .expect("reconciliation");
    id
}

fn line(index: i32, amount: &str, page: i32) -> ExtractedLine {
    ExtractedLine {
        page,
        bbox: Some([100 + index * 20, 50, 112 + index * 20, 950]),
        transaction_date: "2025-11-03".parse().unwrap(),
        description: format!("Line {index}"),
        reference: Some(format!("REF{index}")),
        amount: amount.to_string(),
        running_balance: None,
        confidence: 0.91,
        flags: Vec::new(),
    }
}

fn completed_result(
    lines: Vec<ExtractedLine>,
    pages: usize,
    currency: Option<&str>,
    account_id: Option<Uuid>,
) -> StatementExtraction {
    StatementExtraction {
        status: ExtractionStatus::Completed,
        source: ExtractionSource::Vision,
        model: Some("claude-sonnet-5-5".to_string()),
        prompt_version: "statement-v1".to_string(),
        confidence: Confidence::High,
        classification: Classification {
            is_statement: true,
            document_type: Some(DocumentType::BankStatement),
            score: 0.98,
        },
        account: AccountInfo {
            currency_code: currency.map(str::to_string),
            financial_account_id: account_id,
            financial_account_name: account_id.map(|_| "Bridge Bank".to_string()),
            ..AccountInfo::default()
        },
        period: Period::default(),
        balances: Balances::default(),
        pages: (0..pages)
            .map(|index| ExtractionPage {
                index: index as i32,
                width: 1000,
                height: 1400,
                read: true,
            })
            .collect(),
        lines,
        checks: Vec::new(),
        reasons: Vec::new(),
    }
}

async fn seed_extraction(
    workspace_id: Uuid,
    user_id: i64,
    content_type: &str,
    result: StatementExtraction,
    page_count: usize,
) -> Uuid {
    seed_extraction_with_status(
        workspace_id,
        user_id,
        content_type,
        result,
        page_count,
        "completed",
        "completed",
    )
    .await
}

async fn seed_extraction_with_status(
    workspace_id: Uuid,
    user_id: i64,
    content_type: &str,
    result: StatementExtraction,
    page_count: usize,
    extraction_status: &str,
    page_status: &str,
) -> Uuid {
    seed_extraction_with_status_and_second_page_model(
        workspace_id,
        user_id,
        content_type,
        result,
        page_count,
        (extraction_status, page_status),
        None,
    )
    .await
}

async fn seed_extraction_with_status_and_second_page_model(
    workspace_id: Uuid,
    user_id: i64,
    content_type: &str,
    result: StatementExtraction,
    page_count: usize,
    statuses: (&str, &str),
    second_page_model: Option<String>,
) -> Uuid {
    let extraction_id = str::uuid();
    let original = format!("original-bytes-{extraction_id}").into_bytes();
    let file_sha256 = hex::encode(Sha256::digest(&original));
    let filename = format!("bridge-{extraction_id}.bin");
    let content_type = content_type.to_string();
    let result_model = result.model.clone();
    let result_prompt_version = result.prompt_version.clone();
    let stored_result = db::Json(result.clone());
    let stored_page_result = db::Json(app::statement_reading::extraction::PageReading {
        document_type: DocumentType::BankStatement,
        is_statement: true,
        statement_score: 0.98,
        institution_name: None,
        account_name: None,
        account_mask_last4: None,
        currency_code: result.account.currency_code.clone(),
        period_start: None,
        period_end: None,
        opening_balance: None,
        closing_balance: None,
        total_credits: None,
        total_debits: None,
        lines: Vec::new(),
    });
    let extraction_status = statuses.0.to_string();
    let page_status = statuses.1.to_string();
    let count = page_count as i32;
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO statement_extractions
             (id, workspace_id, uploaded_by, file_sha256, filename, content_type, file_data, page_count, status, model, prompt_version, result)
             VALUES ({extraction_id}, {workspace_id}, {user_id}, {file_sha256}, {filename}, {content_type}, {original}, {count}, {extraction_status}, {result_model}, {result_prompt_version}, {stored_result})"
        )
        .insert()
        .await?;
        for index in 0..page_count as i32 {
            let page_id = str::uuid();
            let png = format!("png-{extraction_id}-{index}").into_bytes();
            let width = 1000_i32;
            let height = 1400_i32;
            let page_result = stored_page_result.clone();
            let status = page_status.clone();
            let model = if index == 1 {
                second_page_model.clone().or_else(|| result_model.clone())
            } else {
                result_model.clone()
            };
            db::query!(
                "INSERT INTO statement_extraction_pages
                 (id, workspace_id, extraction_id, page_index, png, width, height, status, result, model)
                 VALUES ({page_id}, {workspace_id}, {extraction_id}, {index}, {png}, {width}, {height}, {status}, {page_result}, {model})"
            )
            .insert()
            .await?;
        }
        Ok(())
    })
    .await
    .expect("seed extraction");
    extraction_id
}

async fn bridge(workspace_id: Uuid, extraction_id: Uuid) -> laravel::Result<()> {
    NormalizeStatementExtractionJob {
        workspace_id,
        extraction_id,
    }
    .handle()
    .await
}

/// Uses privileged test access to construct legacy/inconsistent extraction states that runtime SQL must not create.
async fn with_terminal_extraction_fixture_mutation<T, F, Fut>(f: F) -> laravel::Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    with_admin_context(|| async {
        db::query!("ALTER TABLE statement_extractions DISABLE TRIGGER statement_extractions_terminal_immutability")
            .statement()
            .await?;
        db::query!(
            "ALTER TABLE statement_extraction_pages DISABLE TRIGGER statement_extraction_pages_terminal_immutability"
        )
        .statement()
        .await?;
        let result = f().await;
        db::query!("ALTER TABLE statement_extractions ENABLE TRIGGER statement_extractions_terminal_immutability")
            .statement()
            .await?;
        db::query!(
            "ALTER TABLE statement_extraction_pages ENABLE TRIGGER statement_extraction_pages_terminal_immutability"
        )
        .statement()
        .await?;
        result
    })
    .await
}

async fn assert_direct_envelope_update_rejected(workspace_id: Uuid, extraction_id: Uuid, field: &str, mutation: &str) {
    let sql = format!(
        "UPDATE ingestion_envelopes SET {field} = {mutation} \
         WHERE workspace_id = '{workspace_id}' AND source_extraction_id = '{extraction_id}'"
    );
    let updated = with_admin_context(async move || {
        let connection = db::default_connection().expect("default database connection");
        connection.query(db::sqlx::AssertSqlSafe(sql)).update().await
    })
    .await;
    assert!(updated.is_err(), "direct SQL mutated immutable envelope field {field}");
}

async fn counts(workspace_id: Uuid) -> (i64, i64, i64, i64) {
    with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
        let envelopes: i64 =
            db::query!("SELECT COUNT(*)::bigint FROM ingestion_envelopes WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?
                .unwrap();
        let items: i64 = db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .unwrap();
        let artifacts: i64 =
            db::query!("SELECT COUNT(*)::bigint FROM ingestion_artifacts WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?
                .unwrap();
        let events: i64 =
            db::query!("SELECT COUNT(*)::bigint FROM ingestion_events WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?
                .unwrap();
        Ok((envelopes, items, artifacts, events))
    })
    .await
    .expect("counts")
}

#[laravel::test]
async fn completed_multipage_pdf_bridges_once_with_ordered_provenance(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-pdf").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut first = line(0, "1250.75", 0);
    first.description = "Café  deposit".into();
    first.reference = Some("réf-001".into());
    let second = line(1, "40.25 DR", 1);
    let result = completed_result(vec![first, second], 2, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "application/pdf", result, 2).await;

    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct EnvelopeRow {
        id: Uuid,
        source_channel: String,
        target_kind: String,
        financial_account_id: Option<Uuid>,
        semantic_input_mode: Option<String>,
        prompt_version: Option<String>,
        ingestion_state: String,
        normalization_version: Option<String>,
        model_version: Option<String>,
    }
    let envelope: EnvelopeRow = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT id, source_channel, target_kind, financial_account_id, semantic_input_mode,
                    prompt_version, ingestion_state, normalization_version, model_version
             FROM ingestion_envelopes WHERE workspace_id = {ws}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("envelope missing"))
    })
    .await?;
    assert_eq!(envelope.source_channel, SourceChannel::PdfStatement.as_str());
    assert_eq!(
        envelope.target_kind,
        IngestionTargetKind::ReconciliationStatementCandidate.as_str()
    );
    assert_eq!(envelope.financial_account_id, Some(fa));
    assert_eq!(envelope.semantic_input_mode.as_deref(), Some("rendered_png"));
    assert_eq!(envelope.prompt_version.as_deref(), Some("statement-v1"));
    assert_eq!(envelope.ingestion_state, "normalized");
    assert_eq!(
        envelope.normalization_version.as_deref(),
        Some("books.extraction-text-normalizer.v1")
    );
    assert_eq!(envelope.model_version.as_deref(), Some("claude-sonnet-5-5"));

    #[derive(db::FromRow)]
    struct ItemRow {
        row_index: i32,
        external_line_id: Option<String>,
        description: String,
        description_normalized: String,
        reference: Option<String>,
        reference_normalized: Option<String>,
        amount: Decimal,
        currency_code: String,
        direction: String,
        confidence: Option<Decimal>,
        extraction_id: Option<Uuid>,
        page: Option<i32>,
        bbox: Option<Value>,
        review_state: String,
        commit_state: String,
        raw_payload: Option<Value>,
    }
    let envelope_id = envelope.id;
    let rows: Vec<ItemRow> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT row_index, external_line_id, description, description_normalized, reference, reference_normalized,
                    amount, currency_code, direction, confidence, extraction_id, page, bbox, review_state, commit_state, raw_payload
             FROM ingestion_items WHERE workspace_id = {ws} AND envelope_id = {envelope_id}
             ORDER BY row_index"
        )
        .select_as()
        .await
    })
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].row_index, 0);
    assert_eq!(rows[0].currency_code, "PHP");
    assert_eq!(
        rows[0].external_line_id.as_deref(),
        Some(format!("extraction:{extraction}:line:0").as_str())
    );
    assert_eq!(rows[0].description, "Café  deposit");
    assert_eq!(rows[0].description_normalized, "café deposit");
    assert_eq!(rows[0].reference.as_deref(), Some("réf-001"));
    assert_eq!(rows[0].reference_normalized.as_deref(), Some("réf-001"));
    assert_eq!(rows[0].amount, "1250.75".parse::<Decimal>().unwrap());
    assert_eq!(rows[0].direction, "inflow");
    assert_eq!(rows[1].amount, "-40.25".parse::<Decimal>().unwrap());
    assert_eq!(rows[1].direction, "outflow");
    assert_eq!(rows[1].page, Some(1));
    assert_eq!(rows[0].extraction_id, Some(extraction));
    assert!(rows.iter().all(|row| row.commit_state == "not_ready"));
    assert!(rows.iter().all(|row| row.review_state == "needs_review"));
    assert!(rows.iter().all(|row| row.confidence.is_some()));
    assert!(rows.iter().all(|row| row.bbox.is_some()));
    assert!(
        rows[0]
            .raw_payload
            .as_ref()
            .unwrap()
            .to_string()
            .contains("final_normalized_page_1000")
    );
    assert!(
        rows[0]
            .raw_payload
            .as_ref()
            .unwrap()
            .to_string()
            .contains("books.extraction-text-normalizer.v1")
    );

    let (envelopes, items, artifacts, events) = counts(ws).await;
    assert_eq!((envelopes, items, artifacts), (1, 2, 4));
    assert!(events >= 8);
    let job_events: i64 = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_events WHERE workspace_id = {ws} AND actor_type = 'job'")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("job event count missing"))
    })
    .await?;
    assert_eq!(job_events, events);
    Ok(())
}

#[laravel::test]
async fn image_extraction_bridges_image_source_and_clean_rows_stay_uncommitted(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-image").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "99.99", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/jpeg", result, 1).await;
    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct Row {
        source_channel: String,
        review_state: String,
        commit_state: String,
    }
    let row: Row = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT e.source_channel, i.review_state, i.commit_state
             FROM ingestion_envelopes e JOIN ingestion_items i
               ON i.workspace_id = e.workspace_id AND i.envelope_id = e.id
             WHERE e.workspace_id = {ws}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("bridge row missing"))
    })
    .await?;
    assert_eq!(row.source_channel, "image_statement");
    assert_eq!(row.review_state, "unreviewed");
    assert_eq!(row.commit_state, "not_ready");
    let (_, items, artifacts, _) = counts(ws).await;
    assert_eq!((items, artifacts), (1, 3));
    Ok(())
}

#[laravel::test]
async fn replayed_job_and_recovery_are_exactly_once_noops(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-replay").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let before = counts(ws).await;
    bridge(ws, extraction).await?;
    let after = counts(ws).await;
    assert_eq!(before, after);

    let dispatched = recover_completed_extraction_bridges().await?;
    assert_eq!(dispatched, 0);
    Ok(())
}

#[laravel::test]
async fn missing_or_inconsistent_model_provenance_quarantines(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-missing-model").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    result.model = None;
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "missing_result_model_provenance").await;

    let (ws2, user2) = workspace(&app, "bridge-inconsistent-page-models").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 2, Some("PHP"), Some(fa2));
    let extraction2 = seed_extraction_with_status_and_second_page_model(
        ws2,
        user2.id as i64,
        "image/png",
        result,
        2,
        ("completed", "completed"),
        Some("other-model".to_string()),
    )
    .await;
    bridge(ws2, extraction2).await?;
    assert_quarantined_reason(ws2, "inconsistent_page_model_provenance").await;

    let (ws3, user3) = workspace(&app, "bridge-mismatched-row-model").await;
    let fa3 = financial_account(ws3, user3.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa3));
    let extraction3 = seed_extraction(ws3, user3.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET model = 'other-model'
             WHERE workspace_id = {ws3} AND id = {extraction3}"
        )
        .update()
        .await
    })
    .await
    .expect("mutate extraction model");
    bridge(ws3, extraction3).await?;
    assert_quarantined_reason(ws3, "model_provenance_mismatch").await;
    Ok(())
}

#[laravel::test]
async fn missing_or_mismatched_prompt_provenance_quarantines(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-prompt-mismatch").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET prompt_version = 'statement-v0'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await
    .expect("mutate row prompt version");
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "prompt_provenance_mismatch:row=statement-v0:result=statement-v1").await;

    let (ws2, user2) = workspace(&app, "bridge-empty-result-prompt").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa2));
    result.prompt_version = "  ".to_string();
    let extraction2 = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    bridge(ws2, extraction2).await?;
    assert_quarantined_reason(ws2, "missing_result_prompt_provenance").await;

    let (ws3, user3) = workspace(&app, "bridge-missing-row-prompt").await;
    let fa3 = financial_account(ws3, user3.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa3));
    let extraction3 = seed_extraction(ws3, user3.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET prompt_version = NULL
             WHERE workspace_id = {ws3} AND id = {extraction3}"
        )
        .update()
        .await
    })
    .await
    .expect("clear row prompt version");
    bridge(ws3, extraction3).await?;
    assert_quarantined_reason(ws3, "missing_extraction_row_prompt_provenance").await;

    let (ws4, user4) = workspace(&app, "bridge-prompt-whitespace-mismatch").await;
    let fa4 = financial_account(ws4, user4.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa4));
    let extraction4 = seed_extraction(ws4, user4.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET prompt_version = 'statement-v1 '
             WHERE workspace_id = {ws4} AND id = {extraction4}"
        )
        .update()
        .await
    })
    .await
    .expect("mutate row prompt whitespace");
    bridge(ws4, extraction4).await?;
    assert_quarantined_reason(ws4, "prompt_provenance_mismatch").await;
    Ok(())
}

#[laravel::test]
async fn non_vision_or_inconsistent_extraction_source_quarantines(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-seeded-result-source").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    result.source = ExtractionSource::Seeded;
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "unsupported_extraction_source:result=seeded").await;
    let semantic_mode_null: bool = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT semantic_input_mode IS NULL FROM ingestion_envelopes WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("semantic input mode missing"))
    })
    .await?;
    assert!(semantic_mode_null);

    let (ws2, user2) = workspace(&app, "bridge-seeded-row-source").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa2));
    let extraction2 = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET source = 'seeded'
             WHERE workspace_id = {ws2} AND id = {extraction2}"
        )
        .update()
        .await
    })
    .await
    .expect("mutate row source");
    bridge(ws2, extraction2).await?;
    assert_quarantined_reason(ws2, "unsupported_extraction_source:row=seeded").await;
    Ok(())
}

#[laravel::test]
async fn outer_completed_result_processing_quarantines_and_stops_recovery_loop(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-result-processing").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    result.status = ExtractionStatus::Processing;
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;

    bridge(ws, extraction).await?;
    assert_quarantined_reason(
        ws,
        "extraction_result_status_inconsistency:row=completed:result=processing",
    )
    .await;
    let queue = queue::fake();
    assert_eq!(recover_completed_extraction_bridges().await?, 0);
    queue.assert_not_pushed::<NormalizeStatementExtractionJob>();
    Ok(())
}

#[laravel::test]
async fn source_extraction_unique_index_rejects_duplicate_identity(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-unique").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let duplicate = with_admin_context(async move || {
        db::query!(
            "INSERT INTO ingestion_envelopes (
                 id, workspace_id, source_channel, target_kind, source_key, source_extraction_id,
                 ingestion_idempotency_key, payload_sha256, correlation_id
             ) VALUES (
                 gen_random_uuid(), {ws}, 'image_statement', 'reconciliation_statement_candidate',
                 'duplicate', {extraction}, 'duplicate', repeat('0', 64), gen_random_uuid()
             )"
        )
        .insert()
        .await
    })
    .await;
    let duplicate_error = duplicate
        .expect_err("duplicate extraction identity must fail")
        .to_string();
    assert!(
        duplicate_error.contains("idx_ingestion_envelopes_source_extraction")
            || duplicate_error.contains("duplicate key"),
        "unexpected duplicate identity error: {duplicate_error}"
    );
    Ok(())
}

async fn assert_quarantined_reason(ws: Uuid, needle: &str) {
    #[derive(db::FromRow)]
    struct Row {
        ingestion_state: String,
        quarantine_reason: Option<String>,
    }
    let row: Row = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT ingestion_state, quarantine_reason FROM ingestion_envelopes WHERE workspace_id = {ws}")
            .select_one_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("quarantined envelope missing"))
    })
    .await
    .expect("quarantine row");
    assert_eq!(
        row.ingestion_state, "quarantined",
        "state for {needle}; reason {:?}",
        row.quarantine_reason
    );
    assert!(row.quarantine_reason.unwrap().contains(needle), "missing {needle}");
    let (_, items, _, _) = counts(ws).await;
    assert_eq!(items, 0);
}

#[laravel::test]
async fn malformed_extraction_evidence_quarantines_without_candidate_rows(app: Application) -> laravel::Result<()> {
    let cases = [
        (
            "missing-currency",
            None,
            "10.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "missing_or_unusable_currency",
        ),
        (
            "no-currency-xxx",
            Some("XXX"),
            "10.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "missing_or_unusable_currency",
        ),
        (
            "unknown-currency",
            Some("ZZZ"),
            "10.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "missing_or_unusable_currency",
        ),
        (
            "currency-mismatch",
            Some("USD"),
            "10.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "currency_mismatch",
        ),
        (
            "zero-amount",
            Some("PHP"),
            "0.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "zero_amount",
        ),
        (
            "scale-amount",
            Some("PHP"),
            "1.000000001",
            0,
            Some([100, 50, 120, 900]),
            1,
            "amount_exceeds_scale_8",
        ),
        (
            "precision-amount",
            Some("PHP"),
            "1000000000000.00",
            0,
            Some([100, 50, 120, 900]),
            1,
            "amount_exceeds_precision_20_8",
        ),
        (
            "bad-amount",
            Some("PHP"),
            "not-money",
            0,
            Some([100, 50, 120, 900]),
            1,
            "invalid_amount",
        ),
        (
            "bad-bbox",
            Some("PHP"),
            "10.00",
            0,
            Some([900, 50, 100, 900]),
            1,
            "malformed_bbox",
        ),
        (
            "bad-page",
            Some("PHP"),
            "10.00",
            8,
            Some([100, 50, 120, 900]),
            1,
            "page_out_of_range",
        ),
        (
            "short-bbox",
            Some("PHP"),
            "10.00",
            0,
            Some([100, 50, 101, 950]),
            1,
            "malformed_bbox",
        ),
        (
            "tall-bbox",
            Some("PHP"),
            "10.00",
            0,
            Some([100, 50, 251, 950]),
            1,
            "malformed_bbox",
        ),
    ];
    for (slug, currency, amount, page, bbox, page_count, needle) in cases {
        let (ws, user) = workspace(&app, slug).await;
        let fa = financial_account(ws, user.id as i64, "PHP").await;
        let mut extracted = line(0, amount, page);
        extracted.bbox = bbox;
        let result = completed_result(vec![extracted], page_count, currency, Some(fa));
        let extraction = seed_extraction(ws, user.id as i64, "image/png", result, page_count).await;
        bridge(ws, extraction).await?;
        assert_quarantined_reason(ws, needle).await;
    }
    Ok(())
}

#[laravel::test]
async fn extraction_bbox_height_boundaries_are_accepted(app: Application) -> laravel::Result<()> {
    for (slug, bbox) in [
        ("bbox-min-height", [100, 50, 104, 950]),
        ("bbox-max-height", [100, 50, 250, 950]),
    ] {
        let (ws, user) = workspace(&app, slug).await;
        let fa = financial_account(ws, user.id as i64, "PHP").await;
        let mut extracted = line(0, "10.00", 0);
        extracted.bbox = Some(bbox);
        let result = completed_result(vec![extracted], 1, Some("PHP"), Some(fa));
        let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
        bridge(ws, extraction).await?;
        assert_eq!(counts(ws).await.1, 1);
    }
    Ok(())
}

#[laravel::test]
async fn missing_unread_and_inconsistent_page_evidence_quarantines(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-bad-pages").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction =
        seed_extraction_with_status(ws, user.id as i64, "image/png", result, 1, "completed", "pending").await;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "unread_or_missing_page_result:0").await;

    let (ws2, user2) = workspace(&app, "bridge-inconsistent-pages").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 2, Some("PHP"), Some(fa2));
    result.pages.pop();
    let extraction = seed_extraction(ws2, user2.id as i64, "image/png", result, 2).await;
    bridge(ws2, extraction).await?;
    assert_quarantined_reason(ws2, "inconsistent_result_page_count").await;

    let (ws3, user3) = workspace(&app, "bridge-page-geometry-mismatch").await;
    let fa3 = financial_account(ws3, user3.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa3));
    result.pages[0].width = 999;
    let extraction = seed_extraction(ws3, user3.id as i64, "image/png", result, 1).await;
    bridge(ws3, extraction).await?;
    assert_quarantined_reason(ws3, "result_page_geometry_mismatch:0").await;

    let (ws4, user4) = workspace(&app, "bridge-malformed-page-result").await;
    let fa4 = financial_account(ws4, user4.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa4));
    let extraction = seed_extraction(ws4, user4.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extraction_pages SET result = '{{}}'::jsonb
             WHERE workspace_id = {ws4} AND extraction_id = {extraction} AND page_index = 0"
        )
        .update()
        .await
    })
    .await?;
    bridge(ws4, extraction).await?;
    assert_quarantined_reason(ws4, "malformed_page_result:0").await;
    Ok(())
}

#[laravel::test]
async fn low_confidence_flags_and_warnings_create_exact_needs_review_reasons(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-review-reasons").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut extracted = line(0, "10.00", 0);
    extracted.confidence = 0.25;
    extracted.flags = vec!["bbox_invalid".to_string(), "overlap".to_string()];
    extracted.bbox = None;
    let mut result = completed_result(vec![extracted], 1, Some("PHP"), Some(fa));
    result.checks.push(Check {
        name: "running_balance".to_string(),
        passed: false,
        severity: Severity::Warning,
        detail: Some("continuity uncertain".to_string()),
    });
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;

    let reason: Option<String> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT reason FROM ingestion_events
             WHERE workspace_id = {ws} AND axis = 'review' AND event_type = 'item.review_state_changed'"
        )
        .scalar()
        .await
    })
    .await?;
    let reason = reason.expect("review reason");
    assert!(reason.contains("low_confidence"));
    assert!(reason.contains("line_flags:bbox_invalid,overlap"));
    assert!(reason.contains("missing_bbox_evidence"));
    assert!(reason.contains("extraction_check_warning:running_balance"));
    Ok(())
}

#[laravel::test]
async fn noncompleted_extractions_do_not_bridge_and_zero_line_completed_is_explicit(
    app: Application,
) -> laravel::Result<()> {
    for (slug, status) in [
        ("bridge-processing", "processing"),
        ("bridge-failed", "failed"),
        ("bridge-rejected", "rejected"),
    ] {
        let (ws, user) = workspace(&app, slug).await;
        let fa = financial_account(ws, user.id as i64, "PHP").await;
        let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
        let extraction =
            seed_extraction_with_status(ws, user.id as i64, "image/png", result, 1, status, "completed").await;
        bridge(ws, extraction).await?;
        assert_eq!(counts(ws).await, (0, 0, 0, 0));
    }

    let (ws, user) = workspace(&app, "bridge-zero-lines").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(Vec::new(), 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let state: Option<String> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT ingestion_state FROM ingestion_envelopes WHERE workspace_id = {ws}")
            .scalar()
            .await
    })
    .await?;
    assert_eq!(state.as_deref(), Some("normalized"));
    assert_eq!(counts(ws).await.1, 0);
    Ok(())
}

#[laravel::test]
async fn artifact_integrity_and_bounded_evidence_have_no_prompt_reply_or_secret_leakage(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-artifacts").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    result.reasons.push("safe reason".to_string());
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct ArtifactRow {
        artifact_kind: String,
        data: Option<Vec<u8>>,
        sha256: String,
        content_type: String,
        byte_size: i64,
        page_index: Option<i32>,
        renderer_name: Option<String>,
        normalized_transform: Option<Value>,
    }
    let rows: Vec<ArtifactRow> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT artifact_kind, data, sha256, content_type, byte_size, page_index, renderer_name, normalized_transform
             FROM ingestion_artifacts WHERE workspace_id = {ws} ORDER BY artifact_kind, page_index"
        )
        .select_as()
        .await
    })
    .await?;
    assert_eq!(rows.len(), 3);
    for row in &rows {
        let data = row.data.as_ref().expect("artifact data");
        assert_eq!(hex::encode(Sha256::digest(data)), row.sha256);
        assert_eq!(data.len() as i64, row.byte_size);
    }
    let evidence = rows
        .iter()
        .find(|row| row.artifact_kind == "extraction_evidence")
        .expect("evidence");
    assert_eq!(evidence.content_type, "application/json");
    let evidence_text = String::from_utf8(evidence.data.clone().unwrap()).unwrap();
    assert!(!evidence_text.contains("SYSTEM_PROMPT"));
    assert!(!evidence_text.contains("api_key"));
    assert!(!evidence_text.contains("provider_reply"));
    assert!(evidence_text.contains("rendered_png"));
    assert!(evidence_text.contains("books.extraction-text-normalizer.v1"));
    assert!(evidence_text.contains("evidence_normalization"));
    assert!(evidence_text.contains("final_normalized_page_1000"));
    assert!(evidence_text.contains("extraction_row_model"));
    assert!(evidence_text.contains("extraction_row_source"));
    assert!(evidence_text.contains("extraction_row_prompt_version"));
    assert!(evidence_text.contains("claude-sonnet-5-5"));
    let evidence_json: Value = serde_json::from_str(&evidence_text).unwrap();
    assert_eq!(evidence_json["pages"][0]["model"], json!("claude-sonnet-5-5"));
    let rendered = rows
        .iter()
        .find(|row| row.artifact_kind == "rendered_page")
        .expect("rendered");
    assert_eq!(rendered.page_index, Some(0));
    assert_eq!(
        rendered.renderer_name.as_deref(),
        Some("books-statement-normalized-png")
    );
    assert_eq!(
        rendered.normalized_transform.as_ref().unwrap()["coordinate_space"],
        json!("final_normalized_page_1000")
    );
    assert_eq!(
        rendered.normalized_transform.as_ref().unwrap()["model"],
        json!("claude-sonnet-5-5")
    );

    let mutation = with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extraction_pages SET model = 'mutated-model'
             WHERE workspace_id = {ws} AND extraction_id = {extraction} AND page_index = 0"
        )
        .update()
        .await
    })
    .await;
    assert!(mutation.is_err(), "direct SQL mutated write-once page model provenance");
    Ok(())
}

#[laravel::test]
async fn rls_isolation_and_direct_sql_provenance_immutability_hold(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-rls-one").await;
    let (other_ws, _other_user) = workspace(&app, "bridge-rls-two").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    let wrong = bridge(other_ws, extraction).await;
    assert!(wrong.is_err());
    assert_eq!(counts(other_ws).await, (0, 0, 0, 0));

    bridge(ws, extraction).await?;
    for (field, mutation) in [
        ("source_channel", "'manual_csv'"),
        ("target_kind", "'ledger_transaction_candidate'"),
        ("source_connection_id", "gen_random_uuid()"),
        ("source_key", "'mutated'"),
        ("source_extraction_id", "NULL"),
        ("external_event_id", "'mutated'"),
        ("external_object_id", "'mutated'"),
        ("ingestion_idempotency_key", "'mutated'"),
        ("payload_sha256", "repeat('f', 64)"),
        ("normalized_payload_sha256", "NULL"),
        ("filename", "'mutated'"),
        ("content_type", "'text/csv'"),
        ("byte_size", "0"),
        ("parser_version", "'mutated'"),
        ("extraction_version", "'mutated'"),
        ("model_version", "'mutated'"),
        ("normalization_version", "'mutated'"),
        ("semantic_input_mode", "NULL"),
        ("prompt_version", "'mutated'"),
    ] {
        assert_direct_envelope_update_rejected(ws, extraction, field, mutation).await;
    }
    Ok(())
}

#[laravel::test]
async fn large_valid_statement_uses_fixed_size_line_membership_evidence(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-large-statement").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let lines = (0..2300)
        .map(|index| {
            let mut extracted = line(index, "10.00", 0);
            extracted.description = format!("L{index}");
            extracted.reference = None;
            extracted.bbox = None;
            extracted
        })
        .collect::<Vec<_>>();
    let result = completed_result(lines, 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;

    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct LargeEvidenceRow {
        ingestion_state: String,
        item_count: i64,
        evidence_bytes: i64,
        evidence_line_count: String,
        chain_algorithm: Option<String>,
        chain_sha256: Option<String>,
        has_embedded_line_identities: bool,
    }
    let evidence: LargeEvidenceRow = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT envelope.ingestion_state,
                    (SELECT COUNT(*)::bigint FROM ingestion_items item
                      WHERE item.workspace_id = envelope.workspace_id AND item.envelope_id = envelope.id) AS item_count,
                    artifact.byte_size AS evidence_bytes,
                    convert_from(artifact.data, 'UTF8')::jsonb->>'line_count' AS evidence_line_count,
                    convert_from(artifact.data, 'UTF8')::jsonb->>'line_identity_algorithm' AS chain_algorithm,
                    convert_from(artifact.data, 'UTF8')::jsonb->>'line_identity_chain_sha256' AS chain_sha256,
                    (convert_from(artifact.data, 'UTF8')::jsonb->'line_identities') IS NOT NULL AS has_embedded_line_identities
             FROM ingestion_envelopes envelope
             JOIN ingestion_artifacts artifact
               ON artifact.workspace_id = envelope.workspace_id
              AND artifact.envelope_id = envelope.id
              AND artifact.id = envelope.extraction_evidence_artifact_id
             WHERE envelope.workspace_id = {ws} AND envelope.source_extraction_id = {extraction}"
        )
        .select_as()
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| laravel::Error::msg("large statement evidence missing"))
    })
    .await?;
    assert_eq!(evidence.ingestion_state, "normalized");
    assert_eq!(evidence.item_count, 2300);
    assert_eq!(evidence.evidence_line_count, "2300");
    assert!(
        evidence.evidence_bytes < 1024 * 1024,
        "fixed-size chain evidence must fit the JSON artifact cap"
    );
    assert_eq!(
        evidence.chain_algorithm.as_deref(),
        Some("books.ingestion.extraction-line-sha256-chain.v2")
    );
    assert_eq!(evidence.chain_sha256.as_deref().map(str::len), Some(64));
    assert!(!evidence.has_embedded_line_identities);

    let item_id: Uuid = db::query!(
        "SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} ORDER BY row_index LIMIT 1"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("large statement item missing"))?;
    IngestionService::transition_commit_state(
        ws,
        item_id,
        CommitState::ReadyToCommit,
        IngestionActor::user(user_id, str::uuid()),
        Some("large statement exact chain readiness".into()),
    )
    .await?;
    Ok(())
}

#[laravel::test]
async fn unicode_decimal_dr_cr_and_multipage_order_are_preserved(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-unicode-money").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let mut first = line(0, "123.45678901 CR", 0);
    first.description = "Émoticône 🦀 ".into();
    first.reference = Some("-✓".into());
    let mut second = line(1, "77.25 DR", 1);
    second.reference = Some("  ".into());
    let third = line(2, "0.00000001", 1);
    let result = completed_result(vec![first, second, third], 2, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 2).await;
    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct Row {
        row_index: i32,
        amount: Decimal,
        direction: String,
        description: String,
        reference: Option<String>,
        page: Option<i32>,
    }
    let rows: Vec<Row> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT row_index, amount, direction, description, reference, page
             FROM ingestion_items WHERE workspace_id = {ws} ORDER BY row_index"
        )
        .select_as()
        .await
    })
    .await?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].row_index, 0);
    assert_eq!(rows[0].amount, "123.45678901".parse::<Decimal>().unwrap());
    assert_eq!(rows[0].direction, "inflow");
    assert_eq!(rows[0].description, "Émoticône 🦀 ");
    assert_eq!(rows[0].reference.as_deref(), Some("-✓"));
    assert_eq!(rows[1].amount, "-77.25".parse::<Decimal>().unwrap());
    assert_eq!(rows[1].direction, "outflow");
    assert_eq!(rows[1].reference.as_deref(), Some("  "));
    assert_eq!(rows[1].page, Some(1));
    assert_eq!(rows[2].amount, "0.00000001".parse::<Decimal>().unwrap());
    assert_eq!(rows[2].direction, "inflow");

    let item_id: Uuid = db::query!(
        "SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} AND row_index = 2"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("unicode extraction item missing"))?;
    IngestionService::transition_commit_state(
        ws,
        item_id,
        CommitState::ReadyToCommit,
        IngestionActor::user(user_id, str::uuid()),
        Some("unicode exact chain readiness".into()),
    )
    .await?;
    Ok(())
}

#[laravel::test]
async fn oversized_evidence_is_bounded_and_large_row_payload_is_bounded(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-oversized-evidence").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    for index in 0..1050 {
        result.checks.push(Check {
            name: format!("warning_{index}"),
            passed: false,
            severity: Severity::Warning,
            detail: Some("x".repeat(1000)),
        });
    }
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let evidence_size: Option<i64> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT byte_size FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND artifact_kind = 'extraction_evidence'"
        )
        .scalar()
        .await
    })
    .await?;
    assert!(evidence_size.unwrap() <= 1024 * 1024);
    assert!(counts(ws).await.1 > 0);

    let (ws2, user2) = workspace(&app, "bridge-large-row").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let mut extracted = line(0, "10.00", 0);
    extracted.description = "x".repeat(100_000);
    let result = completed_result(vec![extracted], 1, Some("PHP"), Some(fa2));
    let extraction = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    bridge(ws2, extraction).await?;
    let size: Option<i64> = with_workspace_context(ws2, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT octet_length(raw_payload::text)::bigint FROM ingestion_items WHERE workspace_id = {ws2}")
            .scalar()
            .await
    })
    .await?;
    assert!(size.unwrap() <= 65_536);
    Ok(())
}

#[laravel::test]
async fn recovery_redispatches_missing_completed_bridge(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-recovery-dispatch").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let _extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    let queue = queue::fake();
    let dispatched = recover_completed_extraction_bridges().await?;
    assert_eq!(dispatched, 1);
    queue.assert_pushed::<NormalizeStatementExtractionJob>();
    Ok(())
}

#[laravel::test]
async fn missing_original_bytes_or_page_png_quarantines_without_candidate_rows(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-missing-original").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions SET file_data = NULL
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "missing_original_upload_bytes").await;

    let (ws2, user2) = workspace(&app, "bridge-missing-png").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa2));
    let extraction = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extraction_pages SET png = NULL
             WHERE workspace_id = {ws2} AND extraction_id = {extraction} AND page_index = 0"
        )
        .update()
        .await
    })
    .await?;
    bridge(ws2, extraction).await?;
    assert_quarantined_reason(ws2, "missing_rendered_page_png:0").await;
    Ok(())
}

#[laravel::test]
async fn unsupported_content_fails_closed_and_nonstatement_completed_result_quarantines(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-unsupported-type").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "application/msword", result, 1).await;
    let outcome = bridge(ws, extraction).await;
    assert!(
        outcome
            .unwrap_err()
            .to_string()
            .contains("unsupported_statement_content_type")
    );
    assert_eq!(counts(ws).await, (0, 0, 0, 0));
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    app::statement_reading::StatementReading::purge_expired().await?;
    #[derive(db::FromRow)]
    struct UnsupportedRetentionRow {
        extraction_rows: i64,
        file_bytes: i64,
        page_rows: i64,
    }
    let retention: UnsupportedRetentionRow = with_admin_context(async move || {
        db::query!(
            "SELECT
                 COUNT(*)::bigint AS extraction_rows,
                 COUNT(*) FILTER (WHERE file_data IS NOT NULL)::bigint AS file_bytes,
                 (SELECT COUNT(*)::bigint FROM statement_extraction_pages WHERE workspace_id = {ws} AND extraction_id = {extraction}) AS page_rows
             FROM statement_extractions WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("unsupported retention aggregate missing"))
    })
    .await?;
    assert_eq!(
        (retention.extraction_rows, retention.file_bytes, retention.page_rows),
        (1, 0, 0)
    );
    let queue = queue::fake();
    assert_eq!(recover_completed_extraction_bridges().await?, 0);
    queue.assert_not_pushed::<NormalizeStatementExtractionJob>();

    let (ws2, user2) = workspace(&app, "bridge-nonstatement").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa2));
    result.classification.is_statement = false;
    let extraction = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    bridge(ws2, extraction).await?;
    assert_quarantined_reason(ws2, "non_statement_extraction").await;
    Ok(())
}

#[laravel::test]
async fn preexisting_conflicting_bridge_identity_fails_closed(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-identity-conflict").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        let mut input = app::ingestion::NewEnvelope::manual(
            ws,
            SourceChannel::ImageStatement,
            IngestionTargetKind::ReconciliationStatementCandidate,
            format!("statement-extraction:{extraction}"),
            format!("normalize-statement-extraction:{extraction}"),
            "e".repeat(64),
            None,
        );
        input.source_extraction_id = Some(extraction);
        input.external_object_id = Some(extraction.to_string());
        input.normalized_payload_sha256 = Some("f".repeat(64));
        input.semantic_input_mode = Some("rendered_png".to_string());
        app::ingestion::IngestionService::create_envelope(input, app::ingestion::IngestionActor::job(str::uuid()))
            .await?;
        Ok(())
    })
    .await?;

    let replay = bridge(ws, extraction).await;
    assert!(replay.unwrap_err().to_string().contains("bridge_identity_conflict"));
    assert_eq!(counts(ws).await, (1, 0, 0, 1));
    Ok(())
}

#[laravel::test]
async fn transient_extraction_purge_preserves_bridged_provenance_and_retained_artifacts(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-retention").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    app::statement_reading::StatementReading::purge_expired().await?;

    #[derive(db::FromRow)]
    struct RetentionRow {
        extraction_rows: i64,
        extraction_file_bytes: i64,
        extraction_pages: i64,
        retained_artifact_bytes: i64,
    }
    let row: RetentionRow = with_admin_context(async move || {
        db::query!(
            "SELECT
                 (SELECT COUNT(*)::bigint FROM statement_extractions WHERE workspace_id = {ws} AND id = {extraction}) AS extraction_rows,
                 (SELECT COUNT(*)::bigint FROM statement_extractions WHERE workspace_id = {ws} AND id = {extraction} AND file_data IS NOT NULL) AS extraction_file_bytes,
                 (SELECT COUNT(*)::bigint FROM statement_extraction_pages WHERE workspace_id = {ws} AND extraction_id = {extraction}) AS extraction_pages,
                 (SELECT COUNT(*)::bigint FROM ingestion_artifacts WHERE workspace_id = {ws} AND data IS NOT NULL) AS retained_artifact_bytes"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("retention aggregate missing"))
    })
    .await?;
    assert_eq!(row.extraction_rows, 1);
    assert_eq!(row.extraction_file_bytes, 0);
    assert_eq!(row.extraction_pages, 0);
    assert_eq!(row.retained_artifact_bytes, 3);

    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("purged bridge item missing"))?;
    with_workspace_context(ws, Some(user.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user.id as i64, str::uuid()),
            Some("post-purge durable evidence readiness".into()),
        )
        .await
    })
    .await?;

    let (ws2, user2) = workspace(&app, "bridge-quarantined-retention").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "0.00", 0)], 1, Some("PHP"), Some(fa2));
    let extraction2 = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    bridge(ws2, extraction2).await?;
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws2} AND id = {extraction2}"
        )
        .update()
        .await
    })
    .await?;
    app::statement_reading::StatementReading::purge_expired().await?;
    let remaining_bytes: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_extractions
             WHERE workspace_id = {ws2} AND id = {extraction2} AND file_data IS NOT NULL"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("count missing"))
    })
    .await?;
    assert_eq!(remaining_bytes, 1);

    let (ws3, user3) = workspace(&app, "bridge-committed-quarantined-retention").await;
    let fa3 = financial_account(ws3, user3.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 8)], 1, Some("PHP"), Some(fa3));
    let extraction3 = seed_extraction(ws3, user3.id as i64, "image/png", result, 1).await;
    bridge(ws3, extraction3).await?;
    assert_quarantined_reason(ws3, "page_out_of_range:8").await;
    let reconciliation3 = reconciliation(ws3, user3.id as i64, fa3).await;
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET expires_at = now() - interval '1 minute', reconciliation_id = {reconciliation3}
             WHERE workspace_id = {ws3} AND id = {extraction3}"
        )
        .update()
        .await
    })
    .await?;
    app::statement_reading::StatementReading::purge_expired().await?;
    #[derive(db::FromRow)]
    struct CommittedQuarantinedRow {
        file_bytes: i64,
        page_rows: i64,
    }
    let committed_quarantined: CommittedQuarantinedRow = with_admin_context(async move || {
        db::query!(
            "SELECT
                 COUNT(*) FILTER (WHERE file_data IS NOT NULL)::bigint AS file_bytes,
                 (SELECT COUNT(*)::bigint FROM statement_extraction_pages WHERE workspace_id = {ws3} AND extraction_id = {extraction3}) AS page_rows
             FROM statement_extractions WHERE workspace_id = {ws3} AND id = {extraction3}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("committed quarantined aggregate missing"))
    })
    .await?;
    assert_eq!(
        (committed_quarantined.file_bytes, committed_quarantined.page_rows),
        (1, 1)
    );
    Ok(())
}

#[laravel::test]
async fn transient_purge_retains_completed_unbridged_extraction_for_recovery(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-recovery-retention").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    app::statement_reading::StatementReading::purge_expired().await?;
    let remaining: i64 = with_admin_context(async move || {
        db::query!("SELECT COUNT(*)::bigint FROM statement_extractions WHERE workspace_id = {ws} AND id = {extraction}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("count missing"))
    })
    .await?;
    assert_eq!(remaining, 1);
    bridge(ws, extraction).await?;
    assert_eq!(counts(ws).await.0, 1);
    Ok(())
}

#[laravel::test]
async fn retained_extraction_evidence_cannot_be_purged_while_envelope_is_nonterminal(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-retention-guard").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let artifact_id: Uuid = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT id FROM ingestion_artifacts WHERE workspace_id = {ws} AND artifact_kind = 'extraction_evidence'"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("artifact missing"))
    })
    .await?;
    let purge = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        app::ingestion::IngestionService::purge_artifact(
            ws,
            artifact_id,
            app::ingestion::IngestionActor::job(str::uuid()),
            Some("test purge".to_string()),
        )
        .await
    })
    .await;
    assert!(
        purge
            .unwrap_err()
            .to_string()
            .contains("cannot be purged while its envelope is nonterminal")
    );
    Ok(())
}

#[laravel::test]
async fn malformed_result_json_quarantines_with_redacted_evidence_and_replays(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-malformed-result-json").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET result = jsonb_set(result, '{{lines,0,transaction_date}}', '\"not-a-date\"'::jsonb)
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;

    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "malformed_extraction_result").await;
    let before = counts(ws).await;
    bridge(ws, extraction).await?;
    assert_eq!(counts(ws).await, before);

    let evidence: Option<Vec<u8>> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT data FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND artifact_kind = 'extraction_evidence'"
        )
        .scalar()
        .await
    })
    .await?;
    let evidence = String::from_utf8(evidence.expect("evidence artifact")).expect("utf8 evidence");
    assert!(evidence.contains("malformed_result"));
    assert!(evidence.contains("json_sha256"));
    assert!(!evidence.contains("Line 0"));
    assert!(!evidence.contains("not-a-date"));
    let evidence_json: Value = serde_json::from_str(&evidence).expect("evidence json");
    assert_eq!(evidence_json["pages"][0]["model"], json!("claude-sonnet-5-5"));
    let rendered_model_matches: bool = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT COALESCE(normalized_transform->>'model', '') = 'claude-sonnet-5-5' FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND artifact_kind = 'rendered_page' AND page_index = 0"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("rendered artifact missing"))
    })
    .await?;
    assert!(rendered_model_matches);

    let (ws2, user2) = workspace(&app, "bridge-missing-result-json").await;
    let fa2 = financial_account(ws2, user2.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa2));
    let extraction2 = seed_extraction(ws2, user2.id as i64, "image/png", result, 1).await;
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET result = NULL
             WHERE workspace_id = {ws2} AND id = {extraction2}"
        )
        .update()
        .await
    })
    .await?;
    bridge(ws2, extraction2).await?;
    assert_quarantined_reason(ws2, "malformed_extraction_result").await;
    Ok(())
}

#[laravel::test]
async fn original_upload_hash_mismatch_quarantines_without_candidate_rows(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-original-hash-mismatch").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user.id as i64, "image/png", result, 1).await;
    let mutated = b"mutated-original-bytes".to_vec();
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions SET file_data = {mutated}
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "original_upload_sha256_mismatch").await;
    Ok(())
}

async fn add_member(workspace_id: Uuid, user_id: i64, role: WorkspaceRole) {
    let member_id = str::uuid();
    let role = role.as_str().to_string();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {workspace_id}, {user_id}, {role})"
    )
    .insert()
    .await
    .expect("add member");
}

#[laravel::test]
async fn extraction_provenance_http_detail_is_scoped_redacted_and_readonly(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "extract-prov-http").await;
    let fa = financial_account(ws, user.id as i64, "PHP").await;
    let mut first = line(0, "1250.75", 0);
    first.description = "Café  deposit with a very long unicode description —  café — extraction audit".into();
    first.reference = Some("réf-001".into());
    first.confidence = 0.42;
    first.flags = vec!["bbox_uncertain".to_string()];
    let mut second = line(1, "40.25 DR", 1);
    second.description = "Second page card fee".into();
    let result = completed_result(vec![first, second], 2, Some("PHP"), Some(fa));
    seed_extraction(ws, user.id as i64, "application/pdf", result, 2).await;
    let extraction: Uuid = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT id FROM statement_extractions WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("extraction missing"))
    })
    .await?;
    bridge(ws, extraction).await?;
    let before = counts(ws).await;

    let items = app
        .get("/w/extract-prov-http/ingestion/items?limit=500")
        .acting_as(&user)
        .await;
    items.assert_status(200);
    let items_json = items.json()["items"].as_array().expect("items array").clone();
    assert_eq!(items_json.len(), 2);
    let first_id = items_json
        .iter()
        .find(|item| item["row_index"] == json!(0))
        .and_then(|item| item["id"].as_str())
        .expect("first row item id");

    let detail_response = app
        .get(format!("/w/extract-prov-http/ingestion/items/{first_id}"))
        .acting_as(&user)
        .await;
    detail_response.assert_status(200);
    let detail = detail_response.json();
    let provenance = &detail["extraction_provenance"];
    assert_eq!(provenance["extraction_id"], json!(extraction.to_string()));
    assert_eq!(provenance["evidence_state"], json!("present"));
    assert_eq!(provenance["extraction_row"]["status"], json!("completed"));
    assert_eq!(provenance["extraction_row"]["source"], json!("vision"));
    assert_eq!(provenance["envelope"]["semantic_input_mode"], json!("rendered_png"));
    assert_eq!(provenance["envelope"]["prompt_version"], json!("statement-v1"));
    assert_eq!(provenance["envelope"]["model_version"], json!("claude-sonnet-5-5"));
    assert_eq!(
        provenance["envelope"]["normalization_version"],
        json!("books.extraction-text-normalizer.v1")
    );
    assert_eq!(
        provenance["evidence"]["evidence_normalization"]["coordinate_space"],
        json!("final_normalized_page_1000")
    );
    assert_eq!(
        provenance["evidence"]["evidence_normalization"]["normalization_version"],
        json!(1)
    );
    assert_eq!(provenance["evidence"]["pages"].as_array().expect("pages").len(), 2);
    assert_eq!(detail["item"]["page"], json!(0));
    assert_eq!(detail["item"]["bbox"], json!([100, 50, 112, 950]));
    assert_eq!(detail["item"]["review_state"], json!("needs_review"));
    assert_eq!(detail["item"]["commit_state"], json!("not_ready"));

    let artifacts = detail["artifacts"].as_array().expect("artifact array");
    assert_eq!(artifacts.len(), 4);
    assert!(
        artifacts
            .iter()
            .any(|artifact| artifact["artifact_kind"] == json!("extraction_evidence"))
    );
    let rendered_zero = artifacts
        .iter()
        .find(|artifact| artifact["artifact_kind"] == json!("rendered_page") && artifact["page_index"] == json!(0))
        .expect("rendered page zero");
    let artifact_id = rendered_zero["id"].as_str().expect("artifact id");
    let evidence_artifact_id = artifacts
        .iter()
        .find(|artifact| artifact["artifact_kind"] == json!("extraction_evidence"))
        .and_then(|artifact| artifact["id"].as_str())
        .expect("evidence artifact id");

    let serialized = serde_json::to_string(&detail).expect("serialize detail");
    for forbidden in [
        "sk-test-secret",
        "provider reply body",
        "raw provider response",
        "system prompt text",
    ] {
        assert!(!serialized.contains(forbidden), "detail leaked {forbidden}");
    }

    let bytes = app
        .get(format!("/w/extract-prov-http/ingestion/artifacts/{artifact_id}/bytes"))
        .acting_as(&user)
        .await;
    bytes.assert_status(200);
    assert_eq!(bytes.header("content-type"), Some("image/png"));
    assert_eq!(bytes.header("cache-control"), Some("private, no-store"));
    assert_eq!(bytes.header("x-content-type-options"), Some("nosniff"));

    let evidence_bytes = app
        .get(format!(
            "/w/extract-prov-http/ingestion/artifacts/{evidence_artifact_id}/bytes"
        ))
        .acting_as(&user)
        .await;
    evidence_bytes.assert_status(404);

    let viewer = create_user("extract-prov-viewer@example.com").await;
    add_member(ws, viewer.id as i64, WorkspaceRole::Viewer).await;
    let viewer_detail = app
        .get(format!("/w/extract-prov-http/ingestion/items/{first_id}"))
        .acting_as(&viewer)
        .await;
    viewer_detail.assert_status(200);
    let viewer_bytes = app
        .get(format!("/w/extract-prov-http/ingestion/artifacts/{artifact_id}/bytes"))
        .acting_as(&viewer)
        .await;
    viewer_bytes.assert_status(200);

    let outsider = create_user("extract-prov-outsider@example.com").await;
    let cross_detail = app
        .get(format!("/w/extract-prov-http/ingestion/items/{first_id}"))
        .acting_as(&outsider)
        .await;
    cross_detail.assert_status(403);
    let cross_bytes = app
        .get(format!("/w/extract-prov-http/ingestion/artifacts/{artifact_id}/bytes"))
        .acting_as(&outsider)
        .await;
    cross_bytes.assert_status(403);

    let (_other_ws, other_owner) = workspace(&app, "extract-prov-other").await;
    let wrong_workspace_detail = app
        .get(format!("/w/extract-prov-other/ingestion/items/{first_id}"))
        .acting_as(&other_owner)
        .await;
    wrong_workspace_detail.assert_status(404);
    let wrong_workspace_bytes = app
        .get(format!("/w/extract-prov-other/ingestion/artifacts/{artifact_id}/bytes"))
        .acting_as(&other_owner)
        .await;
    wrong_workspace_bytes.assert_status(404);

    assert_eq!(
        counts(ws).await,
        before,
        "read-only detail endpoints mutated ingestion state"
    );

    let envelope_id = Uuid::parse_str(detail["envelope"]["id"].as_str().expect("envelope id")).expect("envelope uuid");
    let mismatched_id = str::uuid();
    let mismatched_data = vec![1_u8];
    let mismatched_hash = "0".repeat(64);
    with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, page_index, retention_state
             )
             VALUES (
                 {mismatched_id}, {ws}, {envelope_id}, 'rendered_page', 'postgres_bytea', {mismatched_data},
                 {mismatched_hash}, 'image/png', 1, 0, 'retained'
             )"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    let mismatched_bytes = app
        .get(format!(
            "/w/extract-prov-http/ingestion/artifacts/{mismatched_id}/bytes"
        ))
        .acting_as(&user)
        .await;
    mismatched_bytes.assert_status(422);
    Ok(())
}

#[laravel::test]
async fn manual_csv_item_detail_has_explicit_empty_extraction_provenance(app: Application) -> laravel::Result<()> {
    let (_ws, user) = workspace(&app, "extract-manual-http").await;
    let csv = concat!(
        "date,description,amount,reference,payee,currency,external_line_id\n",
        "2026-12-01,HILLTOP FUEL,-54.20,REF-1,Hilltop,PHP,line-1\n"
    );
    let upload = app
        .post("/w/extract-manual-http/ingestion/uploads")
        .acting_as(&user)
        .json(json!({
            "ingestion_idempotency_key": "manual-no-provenance",
            "filename": "manual.csv",
            "csv_content": csv,
        }))
        .await;
    upload.assert_status(201);
    let upload_json = upload.json();
    let envelope_id = upload_json["upload"]["envelope_id"]
        .as_str()
        .expect("envelope id")
        .to_string();
    let items = app
        .get(format!(
            "/w/extract-manual-http/ingestion/items?envelope_id={envelope_id}"
        ))
        .acting_as(&user)
        .await;
    items.assert_status(200);
    let items_json = items.json();
    let item_id = items_json["items"][0]["id"].as_str().expect("item id").to_string();
    let detail = app
        .get(format!("/w/extract-manual-http/ingestion/items/{item_id}"))
        .acting_as(&user)
        .await;
    detail.assert_status(200);
    assert!(detail.json()["extraction_provenance"].is_null());
    assert!(
        detail.json()["artifacts"]
            .as_array()
            .expect("artifacts")
            .iter()
            .all(|artifact| artifact["artifact_kind"] != json!("extraction_evidence")
                && artifact["artifact_kind"] != json!("rendered_page"))
    );
    Ok(())
}

#[laravel::test]
async fn zero_line_and_quarantined_envelopes_expose_truthful_read_only_states(app: Application) -> laravel::Result<()> {
    let (zero_ws, zero_user) = workspace(&app, "extract-zero-http").await;
    let zero_fa = financial_account(zero_ws, zero_user.id as i64, "PHP").await;
    let zero_result = completed_result(Vec::new(), 1, Some("PHP"), Some(zero_fa));
    let zero_extraction = seed_extraction(zero_ws, zero_user.id as i64, "image/png", zero_result, 1).await;
    bridge(zero_ws, zero_extraction).await?;
    let zero_envelope: Uuid = with_workspace_context(zero_ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT id FROM ingestion_envelopes WHERE workspace_id = {zero_ws}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("zero envelope missing"))
    })
    .await?;
    let zero_detail = app
        .get(format!("/w/extract-zero-http/ingestion/envelopes/{zero_envelope}"))
        .acting_as(&zero_user)
        .await;
    zero_detail.assert_status(200);
    let zero_json = zero_detail.json();
    assert_eq!(zero_json["item_count"], json!(0));
    assert_eq!(zero_json["envelope"]["ingestion_state"], json!("normalized"));
    assert_eq!(zero_json["extraction_provenance"]["evidence"]["line_count"], json!(0));
    assert_eq!(zero_json["extraction_provenance"]["evidence_state"], json!("present"));

    let (quarantine_ws, quarantine_user) = workspace(&app, "extract-quarantine-http").await;
    let quarantine_fa = financial_account(quarantine_ws, quarantine_user.id as i64, "PHP").await;
    let mut quarantine_result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(quarantine_fa));
    quarantine_result.model = None;
    let quarantine_extraction = seed_extraction(
        quarantine_ws,
        quarantine_user.id as i64,
        "image/png",
        quarantine_result,
        1,
    )
    .await;
    bridge(quarantine_ws, quarantine_extraction).await?;
    let quarantine_envelope: Uuid =
        with_workspace_context(quarantine_ws, None, WorkspaceRole::Owner, async move |_ctx| {
            db::query!("SELECT id FROM ingestion_envelopes WHERE workspace_id = {quarantine_ws}")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("quarantine envelope missing"))
        })
        .await?;
    let quarantine_detail = app
        .get(format!(
            "/w/extract-quarantine-http/ingestion/envelopes/{quarantine_envelope}"
        ))
        .acting_as(&quarantine_user)
        .await;
    quarantine_detail.assert_status(200);
    let quarantine_json = quarantine_detail.json();
    assert_eq!(quarantine_json["item_count"], json!(0));
    assert_eq!(quarantine_json["envelope"]["ingestion_state"], json!("quarantined"));
    assert!(
        quarantine_json["envelope"]["quarantine_reason"]
            .as_str()
            .expect("quarantine reason")
            .contains("missing_result_model_provenance")
    );
    assert!(
        quarantine_json["extraction_provenance"]["evidence"]["hard_validation_errors"]
            .as_array()
            .expect("hard validation errors")
            .iter()
            .any(|error| error == "missing_result_model_provenance")
    );
    assert_eq!(
        quarantine_json["extraction_provenance"]["envelope"]["semantic_input_mode"],
        json!("rendered_png")
    );
    Ok(())
}

fn extracted_input(extraction_id: Uuid, index: usize, amount: &str) -> ExtractedStatementLineInput {
    ExtractedStatementLineInput {
        transaction_date: "2025-11-03".parse().unwrap(),
        description: format!("Extracted line {index}"),
        reference: Some(format!("REF{index}")),
        amount: amount.parse::<Decimal>().unwrap(),
        external_id: Some(format!("extraction:{extraction_id}:line:{index}")),
        bbox: Some([100, 50, 112, 950]),
        page: Some(0),
        confidence: "0.910".parse::<Decimal>().unwrap(),
    }
}

#[laravel::test]
async fn staged_shaped_external_id_is_recognized_without_duplicate_insert(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-external-id-recognition").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let reconciliation_id = reconciliation(ws, user_id, fa).await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    let input = extracted_input(extraction, 0, "10.00");

    let first = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, {
        let input = input.clone();
        async move |_ctx| {
            ReconciliationService::add_extracted_statement_lines_with_outcomes(
                ws,
                reconciliation_id,
                extraction,
                vec![input],
            )
            .await
        }
    })
    .await?;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].disposition, ExtractedStatementLineDisposition::Inserted);

    let second = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, {
        let input = input.clone();
        async move |_ctx| {
            ReconciliationService::add_extracted_statement_lines_with_outcomes(
                ws,
                reconciliation_id,
                extraction,
                vec![input],
            )
            .await
        }
    })
    .await?;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].disposition, ExtractedStatementLineDisposition::Existing);
    assert_eq!(second[0].line.id, first[0].line.id);

    let line_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM statement_lines
         WHERE workspace_id = {ws} AND reconciliation_id = {reconciliation_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        line_count, 1,
        "external-ID recognition must not duplicate the existing row"
    );

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::upsert_statement_document(
            ws,
            user_id,
            StatementDocumentInput::new(
                reconciliation_id,
                "statement.pdf".into(),
                "application/pdf".into(),
                b"pdf-bytes".to_vec(),
                vec![("image/png".into(), b"png-bytes".to_vec())],
            )
            .preserving_extraction(extraction),
        )
        .await
    })
    .await?;
    let first_line_id = first[0].line.id;
    let preserved_bbox: Option<Value> =
        db::query!("SELECT bbox FROM statement_lines WHERE workspace_id = {ws} AND id = {first_line_id}")
            .scalar()
            .await?;
    assert!(
        preserved_bbox.is_some(),
        "same-extraction evidence coordinates must survive document refresh"
    );

    let mut conflicting = input;
    conflicting.amount = "11.00".parse::<Decimal>().unwrap();
    let conflict = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::add_extracted_statement_lines_with_outcomes(
            ws,
            reconciliation_id,
            extraction,
            vec![conflicting],
        )
        .await
    })
    .await;
    assert!(
        conflict
            .unwrap_err()
            .to_string()
            .contains("statement_line_external_id_conflict"),
        "same external ID with conflicting economics must fail closed"
    );
    Ok(())
}

#[laravel::test]
async fn concurrent_direct_extraction_commits_recognize_same_external_id_once(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-external-id-race").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let reconciliation_id = reconciliation(ws, user_id, fa).await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    let input = extracted_input(extraction, 0, "10.00");

    let first_input = input.clone();
    let first = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::add_extracted_statement_lines_with_outcomes(
            ws,
            reconciliation_id,
            extraction,
            vec![first_input],
        )
        .await
    });
    let second = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::add_extracted_statement_lines_with_outcomes(
            ws,
            reconciliation_id,
            extraction,
            vec![input],
        )
        .await
    });
    let (first, second) = tokio::join!(first, second);
    let first = first?;
    let second = second?;
    let dispositions = [first[0].disposition, second[0].disposition];
    assert!(dispositions.contains(&ExtractedStatementLineDisposition::Inserted));
    assert!(dispositions.contains(&ExtractedStatementLineDisposition::Existing));
    assert_eq!(first[0].line.id, second[0].line.id);

    let line_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM statement_lines
         WHERE workspace_id = {ws} AND reconciliation_id = {reconciliation_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        line_count, 1,
        "reconciliation lock plus recognition must serialize cross-path races"
    );
    Ok(())
}

#[laravel::test]
async fn direct_sql_cannot_bypass_rendered_evidence_commit_readiness(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-evidence-direct-sql").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;

    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;

    with_admin_context(async move || {
        db::query!(
            "DELETE FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND artifact_kind = 'rendered_page'"
        )
        .delete()
        .await
    })
    .await?;

    let direct_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items
             SET commit_state = 'ready_to_commit'
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        direct_update
            .unwrap_err()
            .to_string()
            .contains("incomplete_rendered_page_evidence"),
        "database layer must reject direct-SQL readiness without complete rendered evidence"
    );

    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged envelope missing"))?;
    let inserted_id = str::uuid();
    let inserted_hash = format!("{:064x}", 9919);
    let inserted_correlation = str::uuid();
    let direct_insert = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, extraction_id, dedupe_hash, commit_state, correlation_id
             ) VALUES (
                 {inserted_id}, {ws}, {envelope_id}, 99, DATE '2025-11-03', 'direct', 'direct',
                 10, 'PHP', 'inflow', {extraction}, {inserted_hash}, 'ready_to_commit', {inserted_correlation}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        direct_insert.is_err(),
        "database layer must also reject direct-SQL insertion of pre-ready rows"
    );
    let inserted_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {ws} AND id = {inserted_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(inserted_count, 0);

    let state: String =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item commit state missing"))?;
    assert_eq!(state, "not_ready");
    Ok(())
}

#[laravel::test]
async fn normalized_extraction_envelope_rejects_item_injection_and_content_mutation(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-exact-item-mapping").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let mut missing_bbox_line = line(1, "-2.50", 0);
    missing_bbox_line.bbox = None;
    let result = completed_result(vec![line(0, "10.00", 0), missing_bbox_line], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;

    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} ORDER BY row_index LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("exact immutable extraction line mapping".into()),
        )
        .await
    })
    .await?;

    let injected_id = str::uuid();
    let injected_hash = format!("{:064x}", 9941);
    let injected_correlation = str::uuid();
    let injection = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, extraction_id, dedupe_hash, correlation_id
             ) VALUES (
                 {injected_id}, {ws}, {envelope_id}, 99, DATE '2025-11-03', 'injected', 'injected',
                 999, 'PHP', 'inflow', {extraction}, {injected_hash}, {injected_correlation}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        injection
            .unwrap_err()
            .to_string()
            .contains("only materialize while the envelope is normalizing"),
        "the exact reviewer injection probe must fail once the extraction envelope is normalized"
    );
    let injected_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {ws} AND id = {injected_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(injected_count, 0);

    let mutation = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items
             SET amount = 999, description = 'mutated', description_normalized = 'mutated'
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        mutation
            .unwrap_err()
            .to_string()
            .contains("extraction ingestion item content is immutable"),
        "equivalent direct-SQL mutation of extraction line content must fail closed"
    );
    let amount_unchanged: bool =
        db::query!("SELECT amount = 10 FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .unwrap_or(false);
    assert!(amount_unchanged);

    with_admin_context(async move || {
        db::query!("DELETE FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .delete()
            .await
    })
    .await?;
    let membership_check = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT assert_ingestion_statement_evidence_complete({ws}, {envelope_id})")
            .statement()
            .await
    })
    .await;
    assert!(
        membership_check
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_line_membership"),
        "readiness must validate exact item count/membership against immutable extraction evidence"
    );
    Ok(())
}

#[laravel::test]
async fn direct_sql_cannot_ready_items_inserted_into_quarantined_envelopes(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-quarantine-direct-sql").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "0.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    assert_quarantined_reason(ws, "zero_amount").await;

    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("quarantined envelope missing"))?;
    let item_id = str::uuid();
    let dedupe_hash = format!("{:064x}", 9929);
    let correlation_id = str::uuid();
    let insert_result = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, extraction_id, dedupe_hash, correlation_id
             ) VALUES (
                 {item_id}, {ws}, {envelope_id}, 0, DATE '2025-11-03', 'direct', 'direct',
                 10, 'PHP', 'inflow', {extraction}, {dedupe_hash}, {correlation_id}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        insert_result
            .unwrap_err()
            .to_string()
            .contains("quarantined envelope evidence"),
        "quarantined extraction envelopes must reject direct normalized item insertion"
    );

    let jump_whitewash = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET ingestion_state = 'normalized'
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        jump_whitewash
            .unwrap_err()
            .to_string()
            .contains("invalid ingestion envelope state transition"),
        "direct SQL must not jump a quarantined envelope to normalized"
    );

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET ingestion_state = 'normalizing'
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .update()
        .await
    })
    .await?;
    let dedupe_hash = format!("{:064x}", 9930);
    let normalizing_insert = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, extraction_id, dedupe_hash, correlation_id
             ) VALUES (
                 {item_id}, {ws}, {envelope_id}, 0, DATE '2025-11-03', 'direct', 'direct',
                 10, 'PHP', 'inflow', {extraction}, {dedupe_hash}, {correlation_id}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        normalizing_insert
            .unwrap_err()
            .to_string()
            .contains("quarantined envelope evidence"),
        "the quarantined-to-normalizing recovery state must not permit new normalized evidence rows"
    );

    let sequenced_whitewash = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET ingestion_state = 'normalized'
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        sequenced_whitewash
            .unwrap_err()
            .to_string()
            .contains("cannot be whitewashed"),
        "even the legal quarantined-to-normalizing reprocess path must not normalize unresolved quarantine evidence"
    );
    let envelope_state: String =
        db::query!("SELECT ingestion_state FROM ingestion_envelopes WHERE workspace_id = {ws} AND id = {envelope_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("envelope state missing"))?;
    assert_eq!(envelope_state, "normalizing");
    Ok(())
}

#[laravel::test]
async fn completed_extraction_result_line_tampering_is_immutable_and_readiness_fails_closed(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-result-line-tamper").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "image/png", result, 1).await;
    bridge(ws, extraction).await?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("positive extraction result provenance control".into()),
        )
        .await?;
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::NotReady,
            IngestionActor::user(user_id, str::uuid()),
            Some("reset positive control".into()),
        )
        .await
    })
    .await?;

    let exact_tamper_sql = format!(
        "UPDATE statement_extractions
         SET result = jsonb_set(result, '{{lines,0,amount}}', '\"999.00\"'::jsonb, false)
         WHERE workspace_id = '{ws}' AND id = '{extraction}'"
    );
    let runtime_tamper_sql = exact_tamper_sql.clone();
    let runtime_tamper = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let connection = db::default_connection().expect("default database connection");
        connection
            .query(db::sqlx::AssertSqlSafe(runtime_tamper_sql))
            .update()
            .await
    })
    .await;
    assert!(
        runtime_tamper
            .unwrap_err()
            .to_string()
            .contains("terminal statement extraction provenance is immutable"),
        "workspace-scoped direct SQL must not mutate completed extraction-result line content"
    );

    let privileged_tamper = with_terminal_extraction_fixture_mutation(async move || {
        let connection = db::default_connection().expect("default database connection");
        connection
            .query(db::sqlx::AssertSqlSafe(exact_tamper_sql.clone()))
            .update()
            .await?;
        Ok(())
    })
    .await;
    assert!(
        privileged_tamper.is_ok(),
        "privileged fixture setup must be able to create legacy inconsistent state for dual-control validation"
    );

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("exact jsonb amount tamper probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_line_provenance"),
        "readiness must compare immutable line identities with current extraction-result lines"
    );
    let state: String =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item commit state missing"))?;
    assert_eq!(state, "not_ready");
    Ok(())
}

#[laravel::test]
async fn extraction_financial_account_correction_recomputes_live_dedupe_state(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-account-correction").await;
    let user_id = user.id as i64;
    let first_account = financial_account(ws, user_id, "PHP").await;
    let second_account = financial_account_on_ledger(ws, user_id, "PHP", "10100").await;
    let usd_account = financial_account_on_ledger(ws, user_id, "USD", "40100").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(first_account));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct ItemDedupeRow {
        dedupe_hash: String,
        transaction_date: Date,
        amount: Decimal,
        direction: String,
        description_normalized: String,
        strong_reference: Option<String>,
        version: i32,
        commit_state: String,
    }

    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("extraction envelope missing"))?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let initial: ItemDedupeRow = db::query!(
        "SELECT dedupe_hash, transaction_date, amount, direction, description_normalized, strong_reference, version, commit_state
         FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("initial dedupe row missing"))?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("initial account readiness".into()),
        )
        .await
    })
    .await?;

    let mismatched_currency = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(
            ws,
            envelope_id,
            usd_account,
            IngestionActor::user(user_id, str::uuid()),
        )
        .await
    })
    .await;
    assert!(
        mismatched_currency.is_err(),
        "currency-mismatched extraction account correction must remain rejected"
    );

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(
            ws,
            envelope_id,
            second_account,
            IngestionActor::user(user_id, str::uuid()),
        )
        .await
    })
    .await?;

    let corrected: ItemDedupeRow = db::query!(
        "SELECT dedupe_hash, transaction_date, amount, direction, description_normalized, strong_reference, version, commit_state
         FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("corrected dedupe row missing"))?;
    assert_ne!(initial.dedupe_hash, corrected.dedupe_hash);
    assert_eq!(corrected.commit_state, "not_ready");
    assert!(corrected.version > initial.version);
    let expected_hash = item_dedupe_hash(ItemDedupeHashInput {
        workspace_id: ws,
        target_kind: IngestionTargetKind::ReconciliationStatementCandidate.as_str(),
        financial_account_id: Some(second_account),
        transaction_date: corrected.transaction_date,
        amount: corrected.amount.clone(),
        direction: &corrected.direction,
        description_normalized: &corrected.description_normalized,
        strong_reference: corrected.strong_reference.as_deref(),
    });
    assert_eq!(corrected.dedupe_hash, expected_hash);

    let direct_wrong_hash = format!("{:064x}", 9941_u64);
    let direct_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items
             SET dedupe_hash = {direct_wrong_hash}
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        direct_update
            .expect_err("direct SQL must not write an arbitrary extraction dedupe hash")
            .to_string()
            .contains("untruthful_extraction_dedupe_state")
    );

    let direct_content_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items
             SET description = 'mutated extraction content'
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        direct_content_update
            .expect_err("raw extraction item content must remain immutable")
            .to_string()
            .contains("extraction ingestion item content is immutable")
    );

    with_admin_context(|| async {
        db::query!("ALTER TABLE ingestion_items DISABLE TRIGGER extraction_items_content_immutability")
            .statement()
            .await?;
        let tampered = format!("{:064x}", 9942_u64);
        let update_result = db::query!(
            "UPDATE ingestion_items
             SET dedupe_hash = {tampered}
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await;
        db::query!("ALTER TABLE ingestion_items ENABLE TRIGGER extraction_items_content_immutability")
            .statement()
            .await?;
        update_result
    })
    .await?;

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("tampered dedupe readiness probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .expect_err("readiness must reject dedupe state inconsistent with live account scope")
            .to_string()
            .contains("untruthful_extraction_dedupe_state")
    );

    with_admin_context(|| async {
        db::query!("ALTER TABLE ingestion_items DISABLE TRIGGER extraction_items_content_immutability")
            .statement()
            .await?;
        let update_result = db::query!(
            "UPDATE ingestion_items
             SET dedupe_hash = {expected_hash}
             WHERE workspace_id = {ws} AND id = {item_id}"
        )
        .update()
        .await;
        db::query!("ALTER TABLE ingestion_items ENABLE TRIGGER extraction_items_content_immutability")
            .statement()
            .await?;
        update_result
    })
    .await?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("corrected account readiness".into()),
        )
        .await
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn extraction_missing_financial_account_can_be_assigned_and_recomputed(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-missing-account-correction").await;
    let user_id = user.id as i64;
    let account = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), None);
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;

    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("extraction envelope missing"))?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let initial_hash: String =
        db::query!("SELECT dedupe_hash FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("initial dedupe hash missing"))?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("missing account readiness".into()),
        )
        .await
    })
    .await?;

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws, envelope_id, account, IngestionActor::user(user_id, str::uuid()))
            .await
    })
    .await?;

    #[derive(db::FromRow)]
    struct AssignedDedupeRow {
        dedupe_hash: String,
        transaction_date: Date,
        amount: Decimal,
        direction: String,
        description_normalized: String,
        strong_reference: Option<String>,
    }

    let assigned: AssignedDedupeRow = db::query!(
        "SELECT dedupe_hash, transaction_date, amount, direction, description_normalized, strong_reference
         FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("assigned dedupe row missing"))?;
    assert_ne!(initial_hash, assigned.dedupe_hash);
    let expected_hash = item_dedupe_hash(ItemDedupeHashInput {
        workspace_id: ws,
        target_kind: IngestionTargetKind::ReconciliationStatementCandidate.as_str(),
        financial_account_id: Some(account),
        transaction_date: assigned.transaction_date,
        amount: assigned.amount.clone(),
        direction: &assigned.direction,
        description_normalized: &assigned.description_normalized,
        strong_reference: assigned.strong_reference.as_deref(),
    });
    assert_eq!(assigned.dedupe_hash, expected_hash);

    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("assigned account readiness".into()),
        )
        .await
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn currency_mismatched_extraction_scope_cannot_become_commit_ready(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-currency-scope-readiness").await;
    let user_id = user.id as i64;
    let php_account = financial_account(ws, user_id, "PHP").await;
    let usd_account = financial_account_on_ledger(ws, user_id, "USD", "10100").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(php_account));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("extraction envelope missing"))?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;

    let reverse_order = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items item
             SET dedupe_hash = public.books_ingestion_item_dedupe_sha256(
                 item.workspace_id,
                 'reconciliation_statement_candidate',
                 {usd_account},
                 item.transaction_date,
                 item.amount,
                 item.direction,
                 item.description_normalized,
                 item.strong_reference
             )
             WHERE item.workspace_id = {ws} AND item.id = {item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        reverse_order
            .expect_err("dedupe-first currency manipulation must fail against the live original scope")
            .to_string()
            .contains("untruthful_extraction_dedupe_state")
    );

    let account_first = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET financial_account_id = {usd_account}
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        account_first
            .expect_err("account-first currency manipulation must fail at the database layer")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );

    with_admin_context(|| async {
        db::query!("ALTER TABLE ingestion_envelopes DISABLE TRIGGER ingestion_envelopes_currency_scope")
            .statement()
            .await?;
        db::query!("ALTER TABLE ingestion_items DISABLE TRIGGER ingestion_items_currency_scope")
            .statement()
            .await?;
        let update_result = async {
            db::query!(
                "UPDATE ingestion_envelopes
                 SET financial_account_id = {usd_account}
                 WHERE workspace_id = {ws} AND id = {envelope_id}"
            )
            .update()
            .await?;
            db::query!(
                "UPDATE ingestion_items item
                 SET dedupe_hash = public.books_ingestion_item_dedupe_sha256(
                     item.workspace_id,
                     'reconciliation_statement_candidate',
                     {usd_account},
                     item.transaction_date,
                     item.amount,
                     item.direction,
                     item.description_normalized,
                     item.strong_reference
                 )
                 WHERE item.workspace_id = {ws} AND item.id = {item_id}"
            )
            .update()
            .await
        }
        .await;
        db::query!("ALTER TABLE ingestion_envelopes ENABLE TRIGGER ingestion_envelopes_currency_scope")
            .statement()
            .await?;
        db::query!("ALTER TABLE ingestion_items ENABLE TRIGGER ingestion_items_currency_scope")
            .statement()
            .await?;
        update_result
    })
    .await?;

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("currency-mismatched canonical dedupe probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .expect_err("readiness must independently reject a currency-mismatched live account scope")
            .to_string()
            .contains("ingestion_item_currency_scope_mismatch")
    );
    let commit_state: String =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item commit state missing"))?;
    assert_eq!(commit_state, "not_ready");
    Ok(())
}

#[laravel::test]
async fn readiness_revalidates_current_extraction_provenance(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-provenance-readiness").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let original_result = result.clone();
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    let correct_file_sha256 = hex::encode(Sha256::digest(format!("original-bytes-{extraction}").as_bytes()));
    bridge(ws, extraction).await?;

    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET model = NULL, source = 'seeded'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("mutated provenance probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_provenance"),
        "readiness must revalidate current row/result/page extraction provenance"
    );
    let state: String =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item commit state missing"))?;
    assert_eq!(state, "not_ready");

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET model = 'claude-sonnet-5-5', source = 'vision', file_sha256 = '0000000000000000000000000000000000000000000000000000000000000000'
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    let hash_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("mutated evidence identity probe".into()),
        )
        .await
    })
    .await;
    assert!(
        hash_readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_provenance"),
        "readiness must revalidate extraction file-hash identity against immutable envelope payload identity"
    );

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET file_sha256 = {correct_file_sha256},
                 result = jsonb_set(result, '{{pages,0,width}}', '999'::jsonb, false)
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    let result_page_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("mutated result page geometry probe".into()),
        )
        .await
    })
    .await;
    assert!(
        result_page_readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_provenance"),
        "readiness must compare current result page provenance with immutable extraction evidence"
    );

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET result = jsonb_set(
                 jsonb_set(result, '{{status}}', '\"processing\"'::jsonb, false),
                 '{{source}}', '\"seeded\"'::jsonb,
                 false
             )
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;
    let result_status_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("mutated result status probe".into()),
        )
        .await
    })
    .await;
    assert!(
        result_status_readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_provenance"),
        "readiness must reject inconsistent embedded result status/source rather than treating null SQL comparisons as valid"
    );

    let restored_result = db::Json(original_result);
    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET result = {restored_result}
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE statement_extraction_pages
             SET width = width + 1
             WHERE workspace_id = {ws} AND extraction_id = {extraction} AND page_index = 0"
        )
        .update()
        .await
    })
    .await?;
    let stored_page_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("mutated stored page geometry probe".into()),
        )
        .await
    })
    .await;
    assert!(
        stored_page_readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_extraction_provenance"),
        "readiness must compare current page rows with immutable extraction evidence identity"
    );
    Ok(())
}

#[laravel::test]
async fn extraction_bridge_backfill_preflight_distinguishes_purged_original_evidence(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-backfill-purged-original").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET file_data = NULL
             WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .update()
        .await
    })
    .await?;

    let report = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::extraction_bridge_backfill_preflight(ws).await
    })
    .await?;
    assert_eq!(report.completed_supported, 1);
    assert_eq!(report.already_bridged, 0);
    assert_eq!(report.unbridged_provenance_present, 1);
    assert_eq!(report.unbridged_detected_not_bridgeable, 1);
    assert_eq!(report.unbridged_evidence_incomplete, 1);
    assert_eq!(report.unbridged_legacy_unprovenanced, 0);
    Ok(())
}

#[laravel::test]
async fn extraction_bridge_backfill_preflight_marks_row_source_and_rendered_evidence_not_bridgeable(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-backfill-hard-evidence").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let source_result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let seeded_source_extraction = seed_extraction(ws, user_id, "application/pdf", source_result, 1).await;
    let png_result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let missing_png_extraction = seed_extraction(ws, user_id, "application/pdf", png_result, 1).await;

    with_terminal_extraction_fixture_mutation(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET source = 'seeded'
             WHERE workspace_id = {ws} AND id = {seeded_source_extraction}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE statement_extraction_pages
             SET png = NULL
             WHERE workspace_id = {ws} AND extraction_id = {missing_png_extraction}"
        )
        .update()
        .await
    })
    .await?;

    let report = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::extraction_bridge_backfill_preflight(ws).await
    })
    .await?;
    assert_eq!(report.completed_supported, 2);
    assert_eq!(report.unbridged_provenance_present, 2);
    assert_eq!(
        report.unbridged_detected_not_bridgeable, 2,
        "row-source mismatch and missing rendered PNG evidence are known bridge blockers"
    );
    assert_eq!(report.unbridged_evidence_incomplete, 1);
    assert_eq!(report.unbridged_legacy_unprovenanced, 0);
    Ok(())
}

#[laravel::test]
async fn missing_rendered_evidence_blocks_commit_readiness_after_truthful_evidence_passes(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-evidence-readiness").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0), line(1, "20.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;

    #[derive(db::FromRow)]
    struct ItemRow {
        id: Uuid,
    }
    let items: Vec<ItemRow> = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} ORDER BY row_index")
            .select_as()
            .await
    })
    .await?;
    assert_eq!(items.len(), 2);
    let first_item = items[0].id;
    let second_item = items[1].id;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            first_item,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("complete evidence positive control".into()),
        )
        .await
    })
    .await?;

    with_admin_context(async move || {
        db::query!(
            "DELETE FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND artifact_kind = 'rendered_page'"
        )
        .delete()
        .await
    })
    .await?;
    let blocked = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            second_item,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("missing evidence probe".into()),
        )
        .await
    })
    .await;
    assert!(
        blocked
            .unwrap_err()
            .to_string()
            .contains("incomplete_rendered_page_evidence"),
        "missing rendered normalized evidence must block readiness"
    );
    let state: String =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {second_item}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing item commit state"))?;
    assert_eq!(state, "not_ready");
    Ok(())
}

#[laravel::test]
async fn extraction_evidence_identity_is_write_once_and_duplicate_evidence_fails_closed(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-evidence-identity").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;
    let rooted_evidence_id: Option<Uuid> = db::query!(
        "SELECT extraction_evidence_artifact_id FROM ingestion_envelopes
         WHERE workspace_id = {ws} AND id = {envelope_id}"
    )
    .scalar()
    .await?;
    assert!(
        rooted_evidence_id.is_some(),
        "bridge must persist immutable extraction evidence identity"
    );

    let prebound_envelope_id = str::uuid();
    let prebound_root = str::uuid();
    let prebound_payload = format!("{:064x}", 9932);
    let prebound_key = format!("prebound-{prebound_envelope_id}");
    let prebound_correlation = str::uuid();
    let prebound_insert = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_envelopes (
                 id, workspace_id, source_channel, target_kind, source_key, ingestion_idempotency_key,
                 payload_sha256, correlation_id, extraction_evidence_artifact_id
             ) VALUES (
                 {prebound_envelope_id}, {ws}, 'manual_csv', 'ledger_transaction_candidate', {prebound_key}, {prebound_key},
                 {prebound_payload}, {prebound_correlation}, {prebound_root}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        prebound_insert
            .unwrap_err()
            .to_string()
            .contains("must be established after artifact persistence"),
        "direct SQL must not insert an envelope prebound to replacement extraction evidence"
    );

    let replacement_root = str::uuid();
    let root_update = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_envelopes
             SET extraction_evidence_artifact_id = {replacement_root}
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        root_update
            .unwrap_err()
            .to_string()
            .contains("extraction evidence identity is immutable"),
        "direct SQL must not rebind an envelope to replacement extraction evidence"
    );

    let duplicate_id = str::uuid();
    let duplicate_data = br#"{"schema_version":"duplicate"}"#.to_vec();
    let duplicate_len = duplicate_data.len() as i64;
    let duplicate_hash = hex::encode(Sha256::digest(&duplicate_data));
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, retention_state
             ) VALUES (
                 {duplicate_id}, {ws}, {envelope_id}, 'extraction_evidence', 'postgres_bytea', {duplicate_data},
                 {duplicate_hash}, 'application/json', {duplicate_len}, 'retained'
             )"
        )
        .insert()
        .await
    })
    .await?;
    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("duplicate extraction evidence probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .unwrap_err()
            .to_string()
            .contains("missing_extraction_evidence_provenance"),
        "duplicate or replacement extraction evidence must fail closed rather than shadow immutable evidence"
    );
    with_admin_context(async move || {
        db::query!(
            "DELETE FROM ingestion_envelopes
             WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .delete()
        .await
    })
    .await?;
    let remaining_envelopes: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_envelopes WHERE workspace_id = {ws} AND id = {envelope_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(
        remaining_envelopes, 0,
        "the composite evidence identity foreign key must not deadlock administrative envelope cleanup"
    );
    Ok(())
}

#[laravel::test]
async fn temporary_shadow_tables_do_not_bypass_item_envelope_invariants(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-shadow-item-invariant").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;

    let item_id = str::uuid();
    let dedupe_hash = format!("{:064x}", 9931);
    let correlation_id = str::uuid();
    let insert = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "CREATE TEMP TABLE ingestion_envelopes ON COMMIT DROP AS
             SELECT * FROM public.ingestion_envelopes WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .statement()
        .await?;
        db::query!("UPDATE ingestion_envelopes SET source_extraction_id = NULL")
            .update()
            .await?;
        db::query!(
            "INSERT INTO public.ingestion_items (
                 id, workspace_id, envelope_id, row_index, transaction_date, description, description_normalized,
                 amount, currency_code, direction, dedupe_hash, correlation_id
             ) VALUES (
                 {item_id}, {ws}, {envelope_id}, 1, DATE '2025-11-04', 'shadow', 'shadow',
                 10, 'PHP', 'inflow', {dedupe_hash}, {correlation_id}
             )"
        )
        .insert()
        .await
    })
    .await;
    assert!(
        insert.unwrap_err().to_string().contains("extraction_id must match"),
        "temporary envelope shadow tables must not bypass extraction provenance invariants"
    );
    let inserted_count: i64 =
        db::query!("SELECT COUNT(*)::bigint FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(inserted_count, 0);
    Ok(())
}

#[laravel::test]
async fn temporary_shadow_tables_do_not_affect_readiness_validation(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-search-path-shadow").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;

    let shadowed_call = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "CREATE TEMP TABLE ingestion_envelopes ON COMMIT DROP AS
             SELECT * FROM public.ingestion_envelopes WHERE workspace_id = {ws} AND id = {envelope_id}"
        )
        .statement()
        .await?;
        db::query!(
            "CREATE TEMP TABLE statement_extractions ON COMMIT DROP AS
             SELECT * FROM public.statement_extractions WHERE workspace_id = {ws} AND id = {extraction}"
        )
        .statement()
        .await?;
        db::query!(
            "CREATE TEMP TABLE statement_extraction_pages ON COMMIT DROP AS
             SELECT * FROM public.statement_extraction_pages WHERE workspace_id = {ws} AND extraction_id = {extraction}"
        )
        .statement()
        .await?;
        db::query!(
            "CREATE TEMP TABLE ingestion_artifacts ON COMMIT DROP AS
             SELECT * FROM public.ingestion_artifacts WHERE workspace_id = {ws} AND envelope_id = {envelope_id}"
        )
        .statement()
        .await?;
        db::query!(
            "UPDATE public.ingestion_artifacts
             SET retention_state = 'purged', data = NULL, purged_at = now(), updated_at = now()
             WHERE workspace_id = {ws} AND envelope_id = {envelope_id} AND artifact_kind = 'rendered_page'"
        )
        .update()
        .await?;
        db::query!("SELECT assert_ingestion_statement_evidence_complete({ws}, {envelope_id})")
            .statement()
            .await
    })
    .await;
    let error = shadowed_call
        .expect_err("shadowed temporary evidence copies must not satisfy readiness validation")
        .to_string();
    assert!(
        error.contains("rendered_page"),
        "fixed-search-path validation must use public purged artifacts rather than temporary shadow tables: {error}"
    );
    Ok(())
}

#[laravel::test]
async fn replacement_original_upload_bytes_cannot_satisfy_payload_digest(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-original-replacement").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    let payload_sha256 = hex::encode(Sha256::digest(format!("original-bytes-{extraction}").as_bytes()));
    bridge(ws, extraction).await?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;

    let purged_probe_payload_sha256 = payload_sha256.clone();
    let purged_probe_id = str::uuid();
    let purged_probe_bytes = b"purged-junk-original".to_vec();
    let purged_probe_len = purged_probe_bytes.len() as i64;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_artifacts
             SET retention_state = 'purged', data = NULL, purged_at = now(), updated_at = now()
             WHERE workspace_id = {ws} AND envelope_id = {envelope_id} AND artifact_kind = 'original_upload'"
        )
        .update()
        .await?;
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, retention_state
             ) VALUES (
                 {purged_probe_id}, {ws}, {envelope_id}, 'original_upload', 'postgres_bytea', {purged_probe_bytes},
                 {purged_probe_payload_sha256}, 'application/pdf', {purged_probe_len}, 'retained'
             )"
        )
        .insert()
        .await
    })
    .await?;
    let purged_probe_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("purge-and-replace original probe".into()),
        )
        .await
    })
    .await;
    assert!(
        purged_probe_readiness
            .unwrap_err()
            .to_string()
            .contains("missing_original_evidence"),
        "the exact purge-then-insert original replacement path must fail closed"
    );

    with_admin_context(async move || {
        db::query!(
            "DELETE FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND envelope_id = {envelope_id} AND artifact_kind = 'original_upload'"
        )
        .delete()
        .await
    })
    .await?;

    let replacement_id = str::uuid();
    let junk_bytes = b"junk-original-upload".to_vec();
    let junk_len = junk_bytes.len() as i64;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, retention_state
             ) VALUES (
                 {replacement_id}, {ws}, {envelope_id}, 'original_upload', 'postgres_bytea', {junk_bytes},
                 {payload_sha256}, 'application/pdf', {junk_len}, 'retained'
             )"
        )
        .insert()
        .await
    })
    .await?;

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("replacement original digest probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness.unwrap_err().to_string().contains("missing_original_evidence"),
        "replacement original bytes must be rejected by actual payload digest validation"
    );
    Ok(())
}

#[laravel::test]
async fn replacement_rendered_page_bytes_cannot_satisfy_evidence_hash(app: Application) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-rendered-replacement").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;
    bridge(ws, extraction).await?;
    let item_id: Uuid =
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND extraction_id = {extraction} LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("bridged item missing"))?;
    let envelope_id: Uuid = db::query!(
        "SELECT id FROM ingestion_envelopes WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("bridge envelope missing"))?;

    let purged_probe_id = str::uuid();
    let purged_probe_bytes = b"purged-fake-rendered-page".to_vec();
    let purged_probe_len = purged_probe_bytes.len() as i64;
    let purged_probe_sha256 = hex::encode(Sha256::digest(&purged_probe_bytes));
    let purged_probe_transform = json!({
        "coordinate_space": "final_normalized_page_1000",
        "normalization_version": 1,
        "semantic_input_mode": "rendered_png",
        "width": 1000,
        "height": 1400,
        "model": "claude-sonnet-5-5",
    });
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_artifacts
             SET retention_state = 'purged', data = NULL, purged_at = now(), updated_at = now()
             WHERE workspace_id = {ws} AND envelope_id = {envelope_id} AND artifact_kind = 'rendered_page'"
        )
        .update()
        .await?;
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, page_index, renderer_name, renderer_version, normalized_transform, retention_state
             ) VALUES (
                 {purged_probe_id}, {ws}, {envelope_id}, 'rendered_page', 'postgres_bytea', {purged_probe_bytes},
                 {purged_probe_sha256}, 'image/png', {purged_probe_len}, 0, 'books-statement-normalized-png',
                 'books-statement-normalized-png.v1', {purged_probe_transform}, 'retained'
             )"
        )
        .insert()
        .await
    })
    .await?;
    let purged_probe_readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("purge-and-replace rendered-page probe".into()),
        )
        .await
    })
    .await;
    assert!(
        purged_probe_readiness
            .unwrap_err()
            .to_string()
            .contains("rendered_page"),
        "the exact purge-then-insert rendered-page replacement path must fail closed"
    );

    with_admin_context(async move || {
        db::query!(
            "DELETE FROM ingestion_artifacts
             WHERE workspace_id = {ws} AND envelope_id = {envelope_id} AND artifact_kind = 'rendered_page'"
        )
        .delete()
        .await
    })
    .await?;

    let replacement_id = str::uuid();
    let fake_png = b"fake-rendered-page".to_vec();
    let fake_len = fake_png.len() as i64;
    let fake_sha256 = hex::encode(Sha256::digest(&fake_png));
    let transform = json!({
        "coordinate_space": "final_normalized_page_1000",
        "normalization_version": 1,
        "semantic_input_mode": "rendered_png",
        "width": 1000,
        "height": 1400,
        "model": "claude-sonnet-5-5",
    });
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_artifacts (
                 id, workspace_id, envelope_id, artifact_kind, storage_backend, data, sha256,
                 content_type, byte_size, page_index, renderer_name, renderer_version, normalized_transform, retention_state
             ) VALUES (
                 {replacement_id}, {ws}, {envelope_id}, 'rendered_page', 'postgres_bytea', {fake_png},
                 {fake_sha256}, 'image/png', {fake_len}, 0, 'books-statement-normalized-png',
                 'books-statement-normalized-png.v1', {transform}, 'retained'
             )"
        )
        .insert()
        .await
    })
    .await?;

    let readiness = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(
            ws,
            item_id,
            CommitState::ReadyToCommit,
            IngestionActor::user(user_id, str::uuid()),
            Some("replacement rendered-page digest probe".into()),
        )
        .await
    })
    .await;
    assert!(
        readiness
            .unwrap_err()
            .to_string()
            .contains("untruthful_rendered_page_provenance"),
        "replacement rendered bytes must be rejected unless their digest matches immutable extraction evidence"
    );
    Ok(())
}

#[laravel::test]
async fn extraction_bridge_backfill_preflight_counts_unprovenanced_history_and_fail_closed_quarantine(
    app: Application,
) -> laravel::Result<()> {
    let (ws, user) = workspace(&app, "bridge-backfill-preflight").await;
    let user_id = user.id as i64;
    let fa = financial_account(ws, user_id, "PHP").await;
    let clean_result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    let clean_extraction = seed_extraction(ws, user_id, "application/pdf", clean_result, 1).await;
    let mut result = completed_result(vec![line(0, "10.00", 0)], 1, Some("PHP"), Some(fa));
    result.model = None;
    result.prompt_version.clear();
    let extraction = seed_extraction(ws, user_id, "application/pdf", result, 1).await;

    let before = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::extraction_bridge_backfill_preflight(ws).await
    })
    .await?;
    assert_eq!(before.completed_supported, 2);
    assert_eq!(before.already_bridged, 0);
    assert_eq!(before.unbridged_provenance_present, 1);
    assert_eq!(before.unbridged_detected_not_bridgeable, 0);
    assert_eq!(before.unbridged_evidence_incomplete, 0);
    assert_eq!(before.unbridged_legacy_unprovenanced, 1);

    let dispatched = recover_completed_extraction_bridges().await?;
    assert!(
        dispatched >= 2,
        "historical completed extractions must be visible to recovery redispatch"
    );
    bridge(ws, extraction).await?;
    #[derive(db::FromRow)]
    struct QuarantineRow {
        ingestion_state: String,
        quarantine_reason: Option<String>,
    }
    let quarantined: QuarantineRow = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT ingestion_state, quarantine_reason FROM ingestion_envelopes
             WHERE workspace_id = {ws} AND source_extraction_id = {extraction}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("unprovenanced backfill envelope missing"))
    })
    .await?;
    assert_eq!(quarantined.ingestion_state, "quarantined");
    assert!(
        quarantined
            .quarantine_reason
            .unwrap_or_default()
            .contains("missing_result_model_provenance")
    );
    let unprovenanced_items: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_items
         WHERE workspace_id = {ws} AND extraction_id = {extraction}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(unprovenanced_items, 0);
    bridge(ws, clean_extraction).await?;

    let after = with_workspace_context(ws, None, WorkspaceRole::Owner, async move |_ctx| {
        CompatibilityService::extraction_bridge_backfill_preflight(ws).await
    })
    .await?;
    assert_eq!(after.completed_supported, 2);
    assert_eq!(after.already_bridged, 2);
    assert_eq!(after.unbridged_provenance_present, 0);
    assert_eq!(after.unbridged_detected_not_bridgeable, 0);
    assert_eq!(after.unbridged_evidence_incomplete, 0);
    assert_eq!(after.unbridged_legacy_unprovenanced, 0);
    Ok(())
}
