use app::models::{User, encrypt_api_key, mask_api_key};
use app::statement_reading::StatementReading;
use app::statement_reading::extraction::{ExtractionStatus, valid_bbox};
use app::statement_reading::pdf::{MAX_PDF_PAGES, prepare_pdf, read_text_layer};
use app::tenancy::with_admin_context;
use base64::{Engine as _, engine::general_purpose};
#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;

use pdf_fixtures::{PdfPageSpec, build_pdf, digital_pdf, noisy_image_pdf, scanned_pdf};

use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::testing::{MakesHttpRequests, TestResponse};
use serde_json::{Value, json};
use tokio::sync::Mutex;

static PDF_TEST_LOCK: Mutex<()> = Mutex::const_new(());

const FAKE_KEY: &str = "sk-test-0123456789abcdefWXYZ";
const ENCRYPTED_PDF_BASE64: &str = "JVBERi0xLjQKJeLjz9MKMSAwIG9iago8PCAvVHlwZSAvQ2F0YWxvZyAvUGFnZXMgMiAwIFIgPj4KZW5kb2JqCjIgMCBvYmoKPDwgL1R5cGUgL1BhZ2VzIC9LaWRzIFszIDAgUl0gL0NvdW50IDEgPj4KZW5kb2JqCjMgMCBvYmoKPDwgL1R5cGUgL1BhZ2UgL1BhcmVudCAyIDAgUiAvTWVkaWFCb3ggWzAgMCA2MTIgNzkyXSAvQ3JvcEJveCBbMCAwIDYxMiA3OTJdIC9Sb3RhdGUgMCAvUmVzb3VyY2VzIDw8IC9Gb250IDw8IC9GMSA0IDAgUiA+PiA+PiAvQ29udGVudHMgNSAwIFIgPj4KZW5kb2JqCjQgMCBvYmoKPDwgL1R5cGUgL0ZvbnQgL1N1YnR5cGUgL1R5cGUxIC9CYXNlRm9udCAvSGVsdmV0aWNhID4+CmVuZG9iago1IDAgb2JqCjw8IC9MZW5ndGggMTU5ID4+CnN0cmVhbQpCVCAvRjEgMTIgVGYgNzIgNzIwIFRkIChCUEkgQ29ycG9yYXRlIENoZWNraW5nKSBUaiAwIC0yMCBUZCAoU3RhdGVtZW50IFBlcmlvZCAyMDI2LTExLTAxIHRvIDIwMjYtMTEtMzApIFRqIDAgLTIwIFRkICgyMDI2LTExLTA0IENvZmZlZSBTdXBwbGllciAxLDIzNC4wMCkgVGogRVQKZW5kc3RyZWFtCmVuZG9iago2IDAgb2JqCjw8IC9GaWx0ZXIgL1N0YW5kYXJkIC9WIDEgL1IgMiAvTGVuZ3RoIDQwIC9QIC00IC9PIDw5MmZlMGY0NDU0YWQ0Yzk2NDQ2OTNmMzNjMDdjYjU0ZjU4N2RjZTFlMjY4MmZlOWVjZWE2MTA3YTFlZjYzMGRkPiAvVSA8ZDA2NDNiYjMyYmI5OTJjNjE2MTA2NWM1OTE3NDA2ODE0ZWIyZDdjMWVhNTM3OTBiNGFjYzNmYTgzN2JmZWI5ND4gPj4KZW5kb2JqCnhyZWYKMCA3CjAwMDAwMDAwMDAgNjU1MzUgZiAKMDAwMDAwMDAxNSAwMDAwMCBuIAowMDAwMDAwMDY0IDAwMDAwIG4gCjAwMDAwMDAxMjEgMDAwMDAgbiAKMDAwMDAwMDI4MCAwMDAwMCBuIAowMDAwMDAwMzUwIDAwMDAwIG4gCjAwMDAwMDA1NjAgMDAwMDAgbiAKdHJhaWxlcgo8PCAvU2l6ZSA3IC9Sb290IDEgMCBSIC9FbmNyeXB0IDYgMCBSIC9JRCBbPGJlZTk1MDM0Mjg2YjkzMGZmNGYzYjBhY2UyMjY3YzliPjxiZWU5NTAzNDI4NmI5MzBmZjRmM2IwYWNlMjI2N2M5Yj5dID4+CnN0YXJ0eHJlZgo3NjYKJSVFT0YK";

fn pdf_reading() -> Value {
    json!({
        "document_type": "bank_statement",
        "is_statement": true,
        "statement_score": 0.97,
        "institution_name": "Bank of the Philippine Islands",
        "account_name": "BPI Corporate Checking",
        "account_mask_last4": "4821",
        "currency_code": "PHP",
        "period_start": "2026-11-01",
        "period_end": "2026-11-30",
        "opening_balance": "1,000.00",
        "closing_balance": "2,234.00",
        "total_credits": "1,234.00",
        "total_debits": "0.00",
        "lines": [{
            "transaction_date": "2026-11-04",
            "description": "Coffee Supplier",
            "reference": "INV-77",
            "amount": "1234.00",
            "running_balance": "2234.00",
            "confidence": 0.95,
            "bbox": [160, 430, 130, 110]
        }],
    })
}

fn openai_reply(content: &str) -> Value {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }],
        "usage": { "prompt_tokens": 1200, "completion_tokens": 300 },
    })
}

async fn workspace(app: &Application, slug: &str) -> laravel::Result<Uuid> {
    let pw = Password::from("Statements!2026");
    let email = format!("{slug}@example.com");
    let owner: User = create!(User {
        name: "PDF Statement Reader",
        email: &email,
        password: &pw,
    })
    .await?;
    let resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": format!("{slug} books"),
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    resp.assert_status(201);
    Ok(resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap())
}

async fn configure_vision(ws_id: Uuid) -> laravel::Result<()> {
    let conn = str::uuid();
    let encrypted = encrypt_api_key(FAKE_KEY)?;
    let mask = mask_api_key(FAKE_KEY);
    let vision = str::uuid();
    let defaults = str::uuid();
    let model_ids = serde_json::to_string(&[vision]).unwrap();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_connections
                 (id, workspace_id, kind, label, base_url, api_key_encrypted, key_mask, supports_json_schema)
             VALUES ({conn}, {ws_id}, 'openai', 'openai', NULL, {encrypted}, {mask}, true)"
        )
        .insert()
        .await?;
        db::query!(
            "INSERT INTO ai_models
                 (id, workspace_id, connection_id, model_id, capabilities, input_price_per_mtok, output_price_per_mtok)
             VALUES ({vision}, {ws_id}, {conn}, 'gpt-4.1-mini', '[\"vision\"]'::jsonb, 0.5, 2)"
        )
        .insert()
        .await?;
        db::query!(
            "INSERT INTO ai_capability_defaults (id, workspace_id, capability, model_ids)
             VALUES ({defaults}, {ws_id}, 'vision', {model_ids}::jsonb)"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

#[derive(db::FromRow)]
struct OwnerRow {
    user_id: i64,
}

async fn owner(ws_id: Uuid) -> laravel::Result<i64> {
    let row: Option<OwnerRow> = with_admin_context(async move || {
        db::query!("SELECT user_id FROM workspace_members WHERE workspace_id = {ws_id} LIMIT 1")
            .select_one_as()
            .await
    })
    .await?;
    Ok(row.expect("workspace owner").user_id)
}

async fn financial_account_id(ws_id: Uuid) -> laravel::Result<Uuid> {
    with_admin_context(async move || {
        db::query!("SELECT id FROM financial_accounts WHERE workspace_id = {ws_id} ORDER BY created_at LIMIT 1")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing financial account"))
    })
    .await
}

async fn create_financial_account(ws_id: Uuid) -> laravel::Result<()> {
    use app::accounting::{CreateFinancialAccountInput, FinancialAccountService};
    use app::models::WorkspaceRole;
    use app::tenancy::with_workspace_context;

    let owner = owner(ws_id).await?;
    with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        let bank_acct_id: Uuid =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '10200' LIMIT 1")
                .scalar()
                .await?
                .expect("10200 bank account");
        FinancialAccountService::create(
            ws_id,
            "PHP",
            CreateFinancialAccountInput {
                account_id: bank_acct_id,
                name: "BPI Corporate Checking".to_string(),
                institution_name: Some("Bank of the Philippine Islands".to_string()),
                account_mask: Some("****4821".to_string()),
                account_kind: "bank".to_string(),
                currency_code: Some("PHP".to_string()),
            },
        )
        .await?;
        Ok(())
    })
    .await
}

async fn probe(app: &Application, slug: &str, user: &User, filename: &str, pdf: &[u8]) -> TestResponse {
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(user)
        .json(json!({
            "filename": filename,
            "content_type": "application/pdf",
            "data_base64": general_purpose::STANDARD.encode(pdf),
            "commit": false,
        }))
        .await
}

fn rerun_once_without_poppler(test_name: &str) -> bool {
    if std::env::var_os("BOOKS_TEST_MISSING_POPPLER").is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(test_name)
        .env("BOOKS_TEST_MISSING_POPPLER", "1")
        .env("PATH", "/definitely-missing-poppler")
        .output()
        .expect("spawn missing-Poppler child test");
    assert!(
        output.status.success(),
        "missing-Poppler child failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[laravel::test]
async fn digital_pdf_text_layer_snaps_boxes_without_changing_vision_semantics(app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-digital";
    let ws_id = workspace(&app, slug).await?;
    configure_vision(ws_id).await?;
    create_financial_account(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(&pdf_reading().to_string()),
        )
        .prevent_stray_requests();
    let pdf = digital_pdf();

    let first = probe(&app, slug, &owner_user, "bpi-november.pdf", &pdf).await;
    assert_eq!(first.status(), 200, "body: {}", first.text());
    let first_body: Value = first.json();
    let extraction_id: Uuid = first_body["extraction_id"]
        .as_str()
        .expect("extraction_id")
        .parse()
        .unwrap();
    assert_eq!(first_body["extraction"]["status"], "processing");

    let duplicate = probe(&app, slug, &owner_user, "renamed-copy.pdf", &pdf).await;
    assert_eq!(duplicate.status(), 200, "body: {}", duplicate.text());
    let duplicate_extraction_id = extraction_id.to_string();
    assert_eq!(
        duplicate.json()["extraction_id"].as_str(),
        Some(duplicate_extraction_id.as_str()),
        "the exact PDF bytes dedupe the upload"
    );

    let result = StatementReading::run(ws_id, extraction_id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(result.lines.len(), 1);
    let line = &result.lines[0];
    assert_eq!(line.transaction_date.to_string(), "2026-11-04");
    assert_eq!(line.description, "Coffee Supplier");
    assert_eq!(line.reference.as_deref(), Some("INV-77"));
    assert_eq!(line.amount, "1234.00");
    let bbox = line.bbox.expect("snapped text-layer bbox");
    assert_eq!(valid_bbox(&bbox), Some(bbox));
    assert!((115..=125).contains(&bbox[1]), "bbox: {bbox:?}");
    assert!((178..=186).contains(&bbox[0]), "bbox: {bbox:?}");
    assert!(!line.flags.contains(&"bbox_invalid".to_string()));
    let evidence = result.check("text_layer_evidence").expect("text evidence check");
    assert!(evidence.passed, "{:?}", result.checks);
    http.assert_sent(|request: &Request| request.data().to_string().contains("statement_page"));
    http.assert_sent_count(1);

    let commit = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(commit.status(), 200, "body: {}", commit.text());
    let commit_body: Value = commit.json();
    assert_eq!(commit_body["created"], true);
    let reconciliation_id = commit_body["reconciliation_id"].as_str().unwrap().to_string();

    let repeat = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(repeat.status(), 200, "body: {}", repeat.text());
    let repeat_body: Value = repeat.json();
    assert_eq!(repeat_body["created"], false);
    assert_eq!(
        repeat_body["reconciliation_id"].as_str(),
        Some(reconciliation_id.as_str())
    );
    let rec_id: Uuid = reconciliation_id.parse().unwrap();
    let line_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing PDF line count"))
    })
    .await?;
    assert_eq!(line_count, 1, "repeat PDF extraction commit must not duplicate lines");
    Ok(())
}

#[laravel::test]
async fn pdf_extraction_is_unavailable_without_a_vision_model(app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-no-vision";
    let ws_id = workspace(&app, slug).await?;
    create_financial_account(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();

    let response = probe(&app, slug, &owner_user, "bpi-november.pdf", &digital_pdf()).await;
    assert_eq!(response.status(), 200, "body: {}", response.text());
    let body: Value = response.json();
    assert_eq!(body["extraction_id"], Value::Null);
    assert_eq!(body["extraction"], Value::Null);
    Ok(())
}

#[laravel::test]
async fn missing_poppler_preserves_manual_pdf_upload_and_commit(app: Application) -> laravel::Result<()> {
    if rerun_once_without_poppler("missing_poppler_preserves_manual_pdf_upload_and_commit") {
        return Ok(());
    }
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-no-poppler";
    let ws_id = workspace(&app, slug).await?;
    create_financial_account(ws_id).await?;
    let financial_account_id = financial_account_id(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();
    let pdf = digital_pdf();

    let probe_response = probe(&app, slug, &owner_user, "bpi-november.pdf", &pdf).await;
    assert_eq!(probe_response.status(), 200, "body: {}", probe_response.text());
    let probe_body: Value = probe_response.json();
    assert_eq!(probe_body["extraction_id"], Value::Null);
    assert_eq!(probe_body["extraction"], Value::Null);
    assert_eq!(probe_body["confidence"], "none");

    let commit = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner_user)
        .json(json!({
            "filename": "bpi-november.pdf",
            "content_type": "application/pdf",
            "data_base64": general_purpose::STANDARD.encode(&pdf),
            "commit": true,
            "auto_match": false,
            "financial_account_id": financial_account_id,
            "statement_start_date": "2026-11-01",
            "statement_end_date": "2026-11-30",
            "statement_ending_balance": "2234.00",
        }))
        .await;
    assert_eq!(commit.status(), 200, "body: {}", commit.text());
    assert_eq!(commit.json()["created"], true);
    Ok(())
}

#[laravel::test]
async fn missing_poppler_fails_vision_pdf_upload_explicitly(app: Application) -> laravel::Result<()> {
    if rerun_once_without_poppler("missing_poppler_fails_vision_pdf_upload_explicitly") {
        return Ok(());
    }
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-vision-no-poppler";
    let ws_id = workspace(&app, slug).await?;
    configure_vision(ws_id).await?;
    create_financial_account(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let response = probe(&app, slug, &owner_user, "bpi-november.pdf", &digital_pdf()).await;
    assert_eq!(response.status(), 422, "body: {}", response.text());
    assert!(
        response.text().contains("PDF runtime unavailable"),
        "body: {}",
        response.text()
    );
    Ok(())
}

#[laravel::test]
async fn scanned_pdf_without_text_falls_back_to_vision_boxes(app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-scanned";
    let ws_id = workspace(&app, slug).await?;
    configure_vision(ws_id).await?;
    create_financial_account(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();
    let mut reading = pdf_reading();
    reading["lines"][0]["bbox"] = json!([130, 117, 145, 441]);
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(&reading.to_string()))
        .prevent_stray_requests();

    let response = probe(&app, slug, &owner_user, "scan.pdf", &scanned_pdf()).await;
    assert_eq!(response.status(), 200, "body: {}", response.text());
    let extraction_id: Uuid = response.json()["extraction_id"].as_str().unwrap().parse().unwrap();
    let result = StatementReading::run(ws_id, extraction_id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(result.lines[0].bbox, Some([130, 117, 145, 441]));
    assert!(result.check("text_layer_evidence").is_none());
    Ok(())
}

#[laravel::test]
async fn malformed_and_over_limit_pdfs_fail_before_extraction(app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let slug = "pdf-invalid";
    let ws_id = workspace(&app, slug).await?;
    configure_vision(ws_id).await?;
    create_financial_account(ws_id).await?;
    let owner_id = owner(ws_id).await?;
    let owner_user = User::find_or_fail(owner_id as u64).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let malformed = probe(&app, slug, &owner_user, "broken.pdf", b"%PDF-1.4\nnot a pdf").await;
    assert_eq!(malformed.status(), 422, "body: {}", malformed.text());
    assert!(malformed.text().contains("malformed") || malformed.text().contains("cannot be opened"));

    let encrypted = general_purpose::STANDARD.decode(ENCRYPTED_PDF_BASE64).unwrap();
    let encrypted_response = probe(&app, slug, &owner_user, "encrypted.pdf", &encrypted).await;
    assert_eq!(encrypted_response.status(), 422, "body: {}", encrypted_response.text());
    assert!(
        encrypted_response.text().contains("password-protected"),
        "body: {}",
        encrypted_response.text()
    );

    let too_many_pages = build_pdf(vec![PdfPageSpec::blank(200, 200); MAX_PDF_PAGES + 1]);
    let over_limit = probe(&app, slug, &owner_user, "too-many.pdf", &too_many_pages).await;
    assert_eq!(over_limit.status(), 422, "body: {}", over_limit.text());
    assert!(
        over_limit.text().contains("limited to 10 pages"),
        "body: {}",
        over_limit.text()
    );

    let zero_page = probe(&app, slug, &owner_user, "zero.pdf", &build_pdf(Vec::new())).await;
    assert_eq!(zero_page.status(), 422, "body: {}", zero_page.text());
    assert!(zero_page.text().contains("contains no pages"));

    let oversized_input = vec![b'x'; 15 * 1024 * 1024 + 1];
    assert!(prepare_pdf(&oversized_input).await.is_err());
    Ok(())
}

#[laravel::test]
async fn noisy_oversized_raster_output_is_rejected(_app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let pdf = noisy_image_pdf();
    assert!(
        pdf.len() <= 15 * 1024 * 1024,
        "fixture input must remain under the upload cap"
    );
    let error = match prepare_pdf(&pdf).await {
        Ok(_) => panic!("noise expands beyond the raster output cap"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("image output limit"), "{error}");
    Ok(())
}

#[laravel::test]
async fn rotated_mixed_size_and_cropbox_geometry_stays_normalized(_app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let mut rotated = PdfPageSpec::text(612, 792, &["2026-11-04 Coffee Supplier 1,234.00"]);
    rotated.rotate = 90;
    rotated.lines = vec![(500, 72, "2026-11-04 Coffee Supplier 1,234.00".to_string())];
    let mut cropped = PdfPageSpec::text(500, 700, &["2026-11-05 Bookstore 25.50"]);
    cropped.crop_box = Some([20, 30, 480, 680]);
    cropped.lines = vec![(72, 600, "2026-11-05 Bookstore 25.50".to_string())];
    let pdf = build_pdf(vec![rotated, cropped]);
    let prepared = prepare_pdf(&pdf).await?;
    assert_eq!(prepared.pages.len(), 2);
    assert_eq!(prepared.text.pages.len(), 2);
    assert!(prepared.text.has_text_layer);
    assert_eq!(prepared.text.pages[0].width_points, 792.0);
    assert_eq!(prepared.text.pages[0].height_points, 612.0);
    assert_eq!(prepared.text.pages[1].width_points, 460.0);
    assert_eq!(prepared.text.pages[1].height_points, 650.0);
    let expected_ranges = [
        ((795..=810), (85..=95), (815..=830), (335..=345)),
        ((100..=115), (105..=118), (120..=132), (435..=450)),
    ];
    for (page, (ymin, xmin, ymax, xmax)) in prepared.text.pages.iter().zip(expected_ranges) {
        let line = page.lines.first().expect("fixture text line");
        let bbox =
            app::statement_reading::pdf::normalized_bbox(line.bbox_points, page.width_points, page.height_points)
                .expect("fixture line inside cropbox");
        assert_eq!(valid_bbox(&bbox), Some(bbox));
        assert!(ymin.contains(&bbox[0]), "bbox: {bbox:?}");
        assert!(xmin.contains(&bbox[1]), "bbox: {bbox:?}");
        assert!(ymax.contains(&bbox[2]), "bbox: {bbox:?}");
        assert!(xmax.contains(&bbox[3]), "bbox: {bbox:?}");
    }
    Ok(())
}

#[laravel::test]
async fn ten_pages_are_accepted_but_eleven_are_rejected(_app: Application) -> laravel::Result<()> {
    let _pdf_permit = PDF_TEST_LOCK.lock().await;
    let accepted = build_pdf(vec![PdfPageSpec::blank(100, 100); MAX_PDF_PAGES]);
    let prepared = prepare_pdf(&accepted).await?;
    assert_eq!(prepared.pages.len(), MAX_PDF_PAGES);

    let rejected = build_pdf(vec![PdfPageSpec::blank(100, 100); MAX_PDF_PAGES + 1]);
    let error = read_text_layer(&rejected)
        .await
        .expect_err("eleven pages exceed the cap");
    assert!(error.to_string().contains("limited to 10 pages"));
    Ok(())
}
