use app::accounting::{CreateReconciliationInput, ReconciliationService};
use app::jobs::{ExtractStatementJob, NormalizeStatementExtractionJob};
use app::models::{User, WorkspaceRole, encrypt_api_key, mask_api_key};
use app::statement_reading::extraction::{
    AccountCandidate, Confidence, ExtractionStatus, PROMPT_VERSION, PageInput, PageReading, StatementExtraction,
    TextLineEvidence, assemble, assemble_with_text_lines, parse_money, valid_bbox,
};
use app::statement_reading::{StatementReading, normalize_image};
use app::tenancy::{with_admin_context, with_workspace_context};
use base64::{Engine as _, engine::general_purpose};
use image::{ImageFormat, RgbImage};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use laravel::time::civil::Date;
use serde_json::{Value, json};

const FAKE_KEY: &str = "sk-test-0123456789abcdefWXYZ";

fn november_page() -> Value {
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
        "opening_balance": "100,000.00",
        "closing_balance": "103,749.50",
        "total_credits": "5,000.00",
        "total_debits": "1,250.50",
        "lines": [
            line("2026-11-03", "Client deposit", "5000.00", "105000.00", [300, 40, 330, 960]),
            line("2026-11-12", "MERALCO BILLS PAYMENT", "-1250.50", "103749.50", [340, 40, 370, 960]),
        ],
    })
}

fn line(date: &str, description: &str, amount: &str, balance: &str, bbox: [i32; 4]) -> Value {
    json!({
        "transaction_date": date,
        "description": description,
        "reference": null,
        "amount": amount,
        "running_balance": balance,
        "confidence": 0.95,
        "bbox": bbox,
    })
}

/// What a model sees in the benchmark screenshot: reconciliation figures and
/// a bank account name, but no statement.
fn benchmark_screenshot(document_type: &str, is_statement: bool, score: f64) -> Value {
    json!({
        "document_type": document_type,
        "is_statement": is_statement,
        "statement_score": score,
        "institution_name": null,
        "account_name": null,
        "account_mask_last4": null,
        "currency_code": null,
        "period_start": null,
        "period_end": null,
        "opening_balance": null,
        "closing_balance": null,
        "total_credits": null,
        "total_debits": null,
        "lines": [],
    })
}

fn page(index: i32, reading: Value) -> PageInput {
    PageInput {
        index,
        width: 1700,
        height: 2200,
        reading: Some(serde_json::from_value::<PageReading>(reading).unwrap()),
    }
}

fn bpi_account() -> AccountCandidate {
    AccountCandidate {
        id: str::uuid(),
        name: "BPI Corporate Checking".into(),
        account_mask: Some("****4821".into()),
        currency_code: "PHP".into(),
        is_active: true,
    }
}

fn read(pages: &[PageInput], accounts: &[AccountCandidate]) -> StatementExtraction {
    assemble(pages, accounts, |_| None)
}

#[test]
fn a_balanced_statement_with_a_matched_account_is_high_confidence() {
    let account = bpi_account();
    let result = read(&[page(0, november_page())], std::slice::from_ref(&account));

    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(result.confidence, Confidence::High);
    assert_eq!(result.account.financial_account_id, Some(account.id));
    assert_eq!(dec(result.balances.closing.as_deref().unwrap()), dec("103749.50"));
    assert_eq!(result.lines.len(), 2);
    assert_eq!(dec(&result.lines[1].amount), dec("-1250.50"));
    assert_eq!(result.lines[0].bbox, Some([300, 40, 330, 960]));
    assert!(result.checks.iter().all(|check| check.passed), "{:?}", result.checks);
}

#[test]
fn the_benchmark_screenshot_is_rejected_whatever_the_model_claims() {
    let honest = read(
        &[page(0, benchmark_screenshot("screenshot", false, 0.05))],
        &[bpi_account()],
    );
    assert_eq!(honest.status, ExtractionStatus::Rejected);
    assert!(honest.reasons[0].contains("screenshot"));

    let unsure = read(
        &[page(0, benchmark_screenshot("bank_statement", true, 0.4))],
        &[bpi_account()],
    );
    assert_eq!(unsure.status, ExtractionStatus::Rejected);

    // Even a confident "statement" verdict is rejected when nothing on the page is statement-shaped.
    let fooled = read(
        &[page(0, benchmark_screenshot("bank_statement", true, 0.92))],
        &[bpi_account()],
    );
    assert_eq!(fooled.status, ExtractionStatus::Rejected);
    assert!(fooled.lines.is_empty());
    assert_eq!(fooled.account.financial_account_id, None);
}

#[test]
fn a_card_statement_balances_as_the_amount_owed() {
    let mut card = november_page();
    card["document_type"] = json!("credit_card_statement");
    card["opening_balance"] = json!("20,000.00");
    card["closing_balance"] = json!("16,500.00");
    card["total_credits"] = json!("5,000.00");
    card["total_debits"] = json!("1,500.00");
    card["lines"] = json!([
        line(
            "2026-11-03",
            "SHELL MAKATI",
            "-1500.00",
            "21500.00",
            [300, 40, 330, 960]
        ),
        line(
            "2026-11-20",
            "PAYMENT - THANK YOU",
            "5000.00",
            "16500.00",
            [340, 40, 370, 960]
        ),
    ]);
    let result = read(&[page(0, card)], &[bpi_account()]);

    assert!(result.checks.iter().all(|check| check.passed), "{:?}", result.checks);
    assert_eq!(result.confidence, Confidence::High);
}

#[test]
fn ambiguous_text_layer_rows_do_not_snap_or_change_line_values() {
    let mut reading = november_page();
    reading["lines"][0]["bbox"] = json!(null);
    let evidence = [
        TextLineEvidence {
            page: 0,
            bbox: [300, 40, 330, 500],
            text: "2026-11-03 Client deposit 5,000.00".to_string(),
        },
        TextLineEvidence {
            page: 0,
            bbox: [340, 40, 370, 500],
            text: "2026-11-03 Client deposit 5,000.00".to_string(),
        },
    ];
    let result = assemble_with_text_lines(&[page(0, reading)], &[bpi_account()], |_| None, &evidence);

    assert_eq!(result.lines[0].bbox, None);
    assert!(result.lines[0].flags.contains(&"bbox_invalid".to_string()));
    assert_eq!(result.lines[0].transaction_date.to_string(), "2026-11-03");
    assert_eq!(result.lines[0].description, "Client deposit");
    assert_eq!(result.lines[0].amount, "5000.00");
}

#[test]
fn an_account_in_another_currency_is_not_matched() {
    let mut account = bpi_account();
    account.currency_code = "USD".into();
    let result = read(&[page(0, november_page())], &[account]);

    assert_eq!(result.account.financial_account_id, None);
    assert_eq!(result.confidence, Confidence::Medium);
}

#[test]
fn a_balance_that_does_not_add_up_drops_to_medium() {
    let mut reading = november_page();
    reading["closing_balance"] = json!("103,750.50");
    let result = read(&[page(0, reading)], &[bpi_account()]);

    assert_eq!(result.confidence, Confidence::Medium);
    let check = result.check("balance_equation").unwrap();
    assert!(!check.passed);
    assert!(check.detail.as_deref().unwrap().contains("103749.50"));
}

#[test]
fn a_broken_running_balance_flags_the_line() {
    let mut reading = november_page();
    reading["lines"][1]["running_balance"] = json!("103,700.00");
    let result = read(&[page(0, reading)], &[bpi_account()]);

    assert!(!result.check("running_balance").unwrap().passed);
    assert!(result.lines[1].flags.contains(&"running_balance_mismatch".to_string()));
    assert!(result.lines[1].confidence <= 0.5);
}

#[test]
fn bad_boxes_are_dropped_and_flagged() {
    let mut reading = november_page();
    reading["lines"][0]["bbox"] = json!([330, 40, 300, 960]);
    reading["lines"][1]["bbox"] = json!([0, 0, 1200, 960]);
    let result = read(&[page(0, reading)], &[bpi_account()]);

    assert!(result.lines.iter().all(|line| line.bbox.is_none()));
    assert!(
        result
            .lines
            .iter()
            .all(|line| line.flags.contains(&"bbox_invalid".to_string()))
    );
    assert_eq!(result.confidence, Confidence::Low);
    assert_eq!(valid_bbox(&[300, 40, 330, 960]), Some([300, 40, 330, 960]));
    assert_eq!(valid_bbox(&[300, 40, 330]), None);
}

#[test]
fn unmatched_accounts_and_unread_pages_stay_below_high() {
    let unmatched = read(&[page(0, november_page())], &[]);
    assert_eq!(unmatched.confidence, Confidence::Medium);
    assert_eq!(unmatched.account.financial_account_id, None);

    let missing = PageInput {
        index: 1,
        width: 1700,
        height: 2200,
        reading: None,
    };
    let partial = read(&[page(0, november_page()), missing], &[bpi_account()]);
    assert_eq!(partial.confidence, Confidence::Medium);
    assert!(!partial.check("pages_complete").unwrap().passed);
}

#[test]
fn an_implausible_period_is_rejected() {
    let mut reading = november_page();
    reading["period_start"] = json!("2026-01-01");
    let result = read(&[page(0, reading)], &[bpi_account()]);
    assert_eq!(result.status, ExtractionStatus::Rejected);
}

#[test]
fn opening_balance_must_continue_the_last_reconciliation() {
    let result = assemble(&[page(0, november_page())], &[bpi_account()], |_| {
        Some(Decimal::from(99_000_i64))
    });
    assert!(!result.check("opening_continuity").unwrap().passed);
}

#[test]
fn money_is_parsed_exactly() {
    assert_eq!(parse_money("₱954,520.00"), Some(dec("954520")));
    assert_eq!(parse_money("(1,250.50)"), Some(dec("-1250.5")));
    assert_eq!(parse_money("1,250.50 DR"), Some(dec("-1250.5")));
    assert_eq!(parse_money("0.1"), Some(dec("0.1")));
    assert!(parse_money("1.2.3").is_none());
    assert!(parse_money("n/a").is_none());
    assert_eq!(parse_money("₱-1,250.50"), Some(dec("-1250.5")));
    assert_eq!(parse_money("-₱1,250.50"), Some(dec("-1250.5")));
    assert_eq!(parse_money("PHP 1,000.00"), Some(dec("1000")));
    assert_eq!(parse_money("1,250.50 CR"), Some(dec("1250.5")));
    assert_eq!(parse_money("$125.00"), Some(dec("125")));
    assert_eq!(parse_money("US$-125.00"), Some(dec("-125")));
    assert_eq!(parse_money("-125.00 DR"), Some(dec("-125")));
    assert_eq!(parse_money("−$125.00"), Some(dec("-125")));
    assert_eq!(parse_money("–1,250.50"), Some(dec("-1250.5")));
    assert!(parse_money("1e3").is_none());
    assert!(parse_money("12-34").is_none());
    assert!(parse_money("1,000.00 USD").is_none());
}

fn dec(raw: &str) -> Decimal {
    raw.parse().unwrap()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    RgbImage::new(width, height)
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
        .unwrap();
    bytes
}

fn base64_bytes(raw: &str) -> Vec<u8> {
    general_purpose::STANDARD.decode(raw).unwrap()
}

#[test]
fn images_are_normalized_and_bounded() {
    let normalized = normalize_image(&png(3000, 1500)).unwrap();
    assert_eq!((normalized.width, normalized.height), (2000, 1000));
    assert!(normalize_image(b"not an image").is_err());
    assert!(normalize_image(b"GIF89a....").is_err());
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
        name: "Statement Reader",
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

async fn connection(
    ws_id: Uuid,
    kind: &str,
    base_url: Option<&str>,
    supports_json_schema: bool,
) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let encrypted = encrypt_api_key(FAKE_KEY)?;
    let mask = mask_api_key(FAKE_KEY);
    let kind = kind.to_string();
    let base_url = base_url.map(str::to_string);
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_connections
                 (id, workspace_id, kind, label, base_url, api_key_encrypted, key_mask, supports_json_schema)
             VALUES ({id}, {ws_id}, {kind}, {kind}, {base_url}, {encrypted}, {mask}, {supports_json_schema})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    Ok(id)
}

async fn model(ws_id: Uuid, connection_id: Uuid, model_id: &str, capabilities: Value) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let model_id = model_id.to_string();
    let capabilities = capabilities.to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_models
                 (id, workspace_id, connection_id, model_id, capabilities, input_price_per_mtok, output_price_per_mtok)
             VALUES ({id}, {ws_id}, {connection_id}, {model_id}, {capabilities}::jsonb, 0.5, 2)"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    Ok(id)
}

async fn set_default(ws_id: Uuid, capability: &str, model_ids: &[Uuid]) -> laravel::Result<()> {
    let id = str::uuid();
    let capability = capability.to_string();
    let model_ids = serde_json::to_string(model_ids).unwrap();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_capability_defaults (id, workspace_id, capability, model_ids)
             VALUES ({id}, {ws_id}, {capability}, {model_ids}::jsonb)
             ON CONFLICT (workspace_id, capability) DO UPDATE SET model_ids = EXCLUDED.model_ids"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

#[laravel::test]
async fn reading_a_statement_image_can_use_subq_savant_as_the_vision_model(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-subq-savant").await?;
    let conn = connection(ws_id, "subq", None, true).await?;
    let vision = model(ws_id, conn, "subq-savant-1.4", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let q = queue::fake();
    let http = client::fake()
        .with(
            "api.subq.ai/v1/chat/completions",
            openai_reply(&november_page().to_string()),
        )
        .prevent_stray_requests();

    let image = normalize_image(&png(800, 1000))?;
    let id = StatementReading::start(ws_id, owner, "synthetic-bpi-statement.png", "image/png", vec![image])
        .await?
        .expect("vision is configured");
    q.assert_pushed::<ExtractStatementJob>();

    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(result.lines.len(), 2);
    assert_eq!(result.model.as_deref(), Some("subq · subq-savant-1.4"));
    http.assert_sent(|request: &Request| {
        let body = request.data();
        request.url() == "https://api.subq.ai/v1/chat/completions"
            && body["model"] == "subq-savant-1.4"
            && body["max_tokens"] == 8000
            && body.get("max_completion_tokens").is_none()
            && body.get("temperature").is_none()
            && body["response_format"]["json_schema"]["name"] == "statement_page"
    });
    Ok(())
}

#[laravel::test]
async fn reading_a_statement_image_stores_a_validated_extraction(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-vision").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let q = queue::fake();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(&november_page().to_string()),
        )
        .prevent_stray_requests();

    let image = normalize_image(&png(800, 1000))?;
    let id = StatementReading::start(
        ws_id,
        owner,
        "Screenshot 2026-12-06.png",
        "image/png",
        vec![image.clone()],
    )
    .await?
    .expect("vision is configured");
    q.assert_pushed::<ExtractStatementJob>();

    let again = StatementReading::start(ws_id, owner, "other-name.png", "image/png", vec![image]).await?;
    assert_eq!(again, Some(id), "the same file reuses its extraction");

    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(
        result.confidence,
        Confidence::Medium,
        "no financial account to match yet"
    );
    assert_eq!(result.lines.len(), 2);
    assert_eq!(result.model.as_deref(), Some("openai · gpt-4.1-mini"));
    q.assert_pushed::<NormalizeStatementExtractionJob>();
    http.assert_sent(|request: &Request| {
        let body = request.data();
        body["response_format"]["json_schema"]["name"] == "statement_page"
            && !body.to_string().contains("Screenshot 2026-12-06")
    });

    let (status, stored) = StatementReading::find(ws_id, id).await?.unwrap();
    assert_eq!(status, ExtractionStatus::Completed);
    assert_eq!(stored.unwrap().lines.len(), 2);

    // A finished extraction is not read again.
    StatementReading::run(ws_id, id).await?;
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn extraction_reuse_requires_the_same_original_file_bytes(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-reuse-identity").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let first = base64_bytes(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAADXRFWHRDb21tZW50AGZpcnN0Qp7m9QAAAABJRU5ErkJggg==",
    );
    let second = base64_bytes(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAADnRFWHRDb21tZW50AHNlY29uZI4XPKUAAAAASUVORK5CYII=",
    );
    assert_ne!(first, second);
    let first_page = normalize_image(&first)?;
    let second_page = normalize_image(&second)?;
    assert_eq!(
        first_page.png, second_page.png,
        "the fixture differs only in original PNG metadata"
    );

    let first_id = StatementReading::start_with_file(
        ws_id,
        owner,
        "first.png",
        "image/png",
        vec![first_page.clone()],
        Some(first.clone()),
    )
    .await?
    .expect("vision is configured");
    let exact_retry = StatementReading::start_with_file(
        ws_id,
        owner,
        "renamed-copy.png",
        "image/png",
        vec![first_page],
        Some(first),
    )
    .await?;
    assert_eq!(
        exact_retry,
        Some(first_id),
        "the exact same original bytes still dedupe"
    );

    let second_id =
        StatementReading::start_with_file(ws_id, owner, "second.png", "image/png", vec![second_page], Some(second))
            .await?
            .expect("vision is configured");
    assert_ne!(
        second_id, first_id,
        "a distinct original file must not inherit another upload's filename, bytes, or extraction"
    );

    Ok(())
}

#[laravel::test]
async fn extraction_reuse_requires_the_current_prompt_version(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-reuse-prompt").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let bytes = base64_bytes(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAADXRFWHRDb21tZW50AGZpcnN0Qp7m9QAAAABJRU5ErkJggg==",
    );
    let page = normalize_image(&bytes)?;
    let first_id = StatementReading::start_with_file(
        ws_id,
        owner,
        "first.png",
        "image/png",
        vec![page.clone()],
        Some(bytes.clone()),
    )
    .await?
    .expect("vision is configured");

    with_admin_context(async move || {
        db::query!("ALTER TABLE statement_extractions DISABLE TRIGGER statement_extractions_terminal_immutability")
            .statement()
            .await?;
        let updated = db::query!(
            "UPDATE statement_extractions
             SET prompt_version = 'statement-v0'
             WHERE workspace_id = {ws_id} AND id = {first_id}"
        )
        .update()
        .await;
        db::query!("ALTER TABLE statement_extractions ENABLE TRIGGER statement_extractions_terminal_immutability")
            .statement()
            .await?;
        updated?;
        Ok(())
    })
    .await?;

    let second_id = StatementReading::start_with_file(ws_id, owner, "copy.png", "image/png", vec![page], Some(bytes))
        .await?
        .expect("stale prompt output must not be reused");
    assert_ne!(second_id, first_id);
    queue.assert_pushed_times::<ExtractStatementJob>(2);

    let prompt_version: String = with_admin_context(async move || {
        db::query!(
            "SELECT prompt_version FROM statement_extractions
             WHERE workspace_id = {ws_id} AND id = {second_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing prompt version"))
    })
    .await?;
    assert_eq!(prompt_version, PROMPT_VERSION);

    Ok(())
}

#[laravel::test]
async fn an_unrelated_screenshot_is_rejected_after_one_page(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-reject").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(&benchmark_screenshot("screenshot", false, 0.03).to_string()),
        )
        .prevent_stray_requests();

    let pages = vec![normalize_image(&png(800, 600))?, normalize_image(&png(800, 601))?];
    let id = StatementReading::start(ws_id, owner, "bpi-statement-nov.png", "image/png", pages)
        .await?
        .unwrap();
    let result = StatementReading::run(ws_id, id).await?;

    assert_eq!(result.status, ExtractionStatus::Rejected);
    assert!(result.lines.is_empty());
    http.assert_sent_count(1);
    Ok(())
}

#[derive(db::FromRow)]
struct PageStatusRow {
    page_index: i32,
    status: String,
}

async fn page_statuses(ws_id: Uuid, extraction_id: Uuid) -> laravel::Result<Vec<(i32, String)>> {
    let rows: Vec<PageStatusRow> = with_admin_context(async move || {
        db::query!(
            "SELECT page_index, status FROM statement_extraction_pages
             WHERE workspace_id = {ws_id} AND extraction_id = {extraction_id}
             ORDER BY page_index ASC"
        )
        .select_as()
        .await
    })
    .await?;
    Ok(rows.into_iter().map(|row| (row.page_index, row.status)).collect())
}

#[laravel::test]
async fn a_transient_provider_timeout_is_retried_and_resumes_completed_pages(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-timeout-retry").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&november_page().to_string()))
                .push(408)
                .push(openai_reply(&november_page().to_string())),
        )
        .prevent_stray_requests();

    let pages = vec![normalize_image(&png(800, 600))?, normalize_image(&png(800, 601))?];
    let id = StatementReading::start(ws_id, owner, "two-page.png", "image/png", pages)
        .await?
        .unwrap();

    let first = StatementReading::run(ws_id, id).await;
    assert!(
        first.is_err(),
        "the timeout should bubble up for the queued job to retry"
    );
    assert_eq!(
        page_statuses(ws_id, id).await?,
        vec![(0, "completed".into()), (1, "pending".into())]
    );
    let (status, _) = StatementReading::find(ws_id, id).await?.unwrap();
    assert_eq!(status, ExtractionStatus::Processing);

    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert!(result.pages.iter().all(|page| page.read));
    http.assert_sent_count(3);
    Ok(())
}

#[laravel::test]
async fn completed_pages_preserve_model_provenance_across_finish_retry(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-model-retry").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake().prevent_stray_requests();

    let id = StatementReading::start(
        ws_id,
        owner,
        "one-page.png",
        "image/png",
        vec![normalize_image(&png(800, 600))?],
    )
    .await?
    .unwrap();
    let page_result = db::Json(november_page());
    let page_model = "openai · gpt-4.1-mini";
    with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE statement_extraction_pages
             SET status = 'completed', result = {page_result}, model = {page_model}, updated_at = now()
             WHERE workspace_id = {ws_id} AND extraction_id = {id} AND page_index = 0"
        )
        .update()
        .await
    })
    .await?;

    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    assert_eq!(result.model.as_deref(), Some(page_model));
    http.assert_sent_count(0);
    Ok(())
}

#[laravel::test]
async fn a_transient_provider_5xx_is_retried_after_internal_retries(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-5xx-retry").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(500)
                .push(500)
                .push(500)
                .push(openai_reply(&november_page().to_string())),
        )
        .prevent_stray_requests();

    let id = StatementReading::start(
        ws_id,
        owner,
        "one-page.png",
        "image/png",
        vec![normalize_image(&png(800, 600))?],
    )
    .await?
    .unwrap();
    let first = StatementReading::run(ws_id, id).await;
    assert!(
        first.is_err(),
        "an exhausted 5xx provider call should bubble up for job retry"
    );
    assert_eq!(page_statuses(ws_id, id).await?, vec![(0, "pending".into())]);

    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Completed);
    http.assert_sent_count(4);
    Ok(())
}

#[laravel::test]
async fn final_provider_timeout_failure_is_explicit_and_manual(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-timeout-exhausted").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", 408)
        .prevent_stray_requests();

    let id = StatementReading::start(
        ws_id,
        owner,
        "timeout.png",
        "image/png",
        vec![normalize_image(&png(800, 600))?],
    )
    .await?
    .unwrap();
    let error = StatementReading::run(ws_id, id).await.expect_err("timeout error");
    StatementReading::abandon(ws_id, id, &error).await?;

    let (status, result) = StatementReading::find(ws_id, id).await?.unwrap();
    assert_eq!(status, ExtractionStatus::Failed);
    let result = result.unwrap();
    assert!(
        result
            .reasons
            .iter()
            .any(|reason| reason.contains("vision provider timed out")),
        "unexpected reasons: {:?}",
        result.reasons
    );
    let stored_error: Option<String> = with_admin_context(async move || {
        db::query!("SELECT error FROM statement_extractions WHERE workspace_id = {ws_id} AND id = {id}")
            .scalar()
            .await
    })
    .await?;
    assert_eq!(stored_error.as_deref(), Some("timeout"));
    Ok(())
}

#[laravel::test]
async fn a_non_transient_provider_error_does_not_bubble_for_job_retry(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-nontransient").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake()
        .with("api.openai.com/v1/chat/completions", 400)
        .prevent_stray_requests();

    let id = StatementReading::start(
        ws_id,
        owner,
        "bad.png",
        "image/png",
        vec![normalize_image(&png(800, 600))?],
    )
    .await?
    .unwrap();
    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Failed);
    assert_eq!(page_statuses(ws_id, id).await?, vec![(0, "failed".into())]);
    // OpenAI-compatible structured output retries once without native schema support after a 400.
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn without_a_vision_model_nothing_is_read(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-off").await?;
    let owner = owner_id(ws_id).await?;
    let q = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let image = normalize_image(&png(400, 400))?;
    assert_eq!(
        StatementReading::start(ws_id, owner, "s.png", "image/png", vec![image]).await?,
        None
    );
    q.assert_not_pushed::<ExtractStatementJob>();
    Ok(())
}

#[laravel::test]
async fn a_spent_budget_fails_without_reading(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-budget").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let http = client::fake().prevent_stray_requests();
    with_admin_context(async move || {
        db::query!("UPDATE workspaces SET ai_monthly_request_cap = 0 WHERE id = {ws_id}")
            .update()
            .await?;
        Ok(())
    })
    .await?;

    let id = StatementReading::start(
        ws_id,
        owner,
        "s.png",
        "image/png",
        vec![normalize_image(&png(400, 400))?],
    )
    .await?
    .unwrap();
    let result = StatementReading::run(ws_id, id).await?;
    assert_eq!(result.status, ExtractionStatus::Failed);
    assert_eq!(result.confidence, Confidence::None);
    http.assert_sent_count(0);
    Ok(())
}

#[laravel::test]
async fn a_read_the_job_gave_up_on_fails_and_is_not_reused(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-abandon").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _q = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let image = normalize_image(&png(400, 400))?;
    let id = StatementReading::start(ws_id, owner, "s.png", "image/png", vec![image.clone()])
        .await?
        .unwrap();
    StatementReading::abandon(ws_id, id, &laravel::Error::msg("job timed out")).await?;

    let (status, stored) = StatementReading::find(ws_id, id).await?.unwrap();
    assert_eq!(status, ExtractionStatus::Failed);
    assert_eq!(stored.unwrap().confidence, Confidence::None);
    let retry = StatementReading::start(ws_id, owner, "s.png", "image/png", vec![image]).await?;
    assert!(
        retry.is_some_and(|retry| retry != id),
        "a re-upload starts a fresh read"
    );
    Ok(())
}

#[derive(db::FromRow)]
struct OwnerRow {
    user_id: i64,
}

async fn owner_id(ws_id: Uuid) -> laravel::Result<i64> {
    let row: Option<OwnerRow> = with_admin_context(async move || {
        db::query!("SELECT user_id FROM workspace_members WHERE workspace_id = {ws_id} LIMIT 1")
            .select_one_as()
            .await
    })
    .await?;
    Ok(row.expect("workspace owner").user_id)
}

async fn create_financial_account(ws_id: Uuid, owner: i64) -> laravel::Result<Uuid> {
    use app::accounting::{CreateFinancialAccountInput, FinancialAccountService};
    use app::models::WorkspaceRole;
    use app::tenancy::with_workspace_context;

    with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        let bank_acct_id: Uuid =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '10200' LIMIT 1")
                .scalar()
                .await?
                .expect("10200 bank account");
        let fa = FinancialAccountService::create(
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
        Ok(fa.id)
    })
    .await
}

async fn completed_contract_extraction(ws_id: Uuid, owner: i64, fa_id: Uuid) -> laravel::Result<Uuid> {
    let original = png(400, 500);
    let normalized = normalize_image(&original)?;
    let extraction_id = StatementReading::start_with_file(
        ws_id,
        owner,
        "bpi-november.png",
        "image/png",
        vec![normalized],
        Some(original),
    )
    .await?
    .expect("vision is configured");
    let completed = read(
        &[page(0, november_page())],
        &[AccountCandidate {
            id: fa_id,
            name: "BPI Corporate Checking".into(),
            account_mask: Some("****4821".into()),
            currency_code: "PHP".into(),
            is_active: true,
        }],
    );
    assert_eq!(completed.status, ExtractionStatus::Completed);
    let stored_result = db::Json(completed);
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET status = 'completed', result = {stored_result}, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {extraction_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    Ok(extraction_id)
}

#[derive(db::FromRow)]
struct ContractLineRow {
    bbox: Option<Value>,
    page: Option<i32>,
    confidence: Option<Decimal>,
    extraction_id: Option<Uuid>,
}

#[laravel::test]
async fn smart_upload_exposes_extraction_poll_and_idempotent_commit(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-contract").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    let probe = app
        .post("/w/statement-contract/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "filename": "bpi-november.png",
            "content_type": "image/png",
            "data_base64": png_b64,
            "commit": false,
        }))
        .await;
    assert_eq!(probe.status(), 200, "body: {}", probe.text());
    let probe_body: Value = probe.json();
    let extraction_id: Uuid = probe_body["extraction_id"]
        .as_str()
        .expect("extraction_id")
        .parse()
        .unwrap();
    assert_eq!(probe_body["extraction"]["status"], "processing");
    assert_eq!(probe_body["extraction"]["pages"][0]["index"], 0);
    assert_eq!(probe_body["extraction_reused"], false);
    queue.assert_pushed_times::<ExtractStatementJob>(1);

    let repeat_probe = app
        .post("/w/statement-contract/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "filename": "renamed-copy.png",
            "content_type": "image/png",
            "data_base64": png_b64,
            "commit": false,
        }))
        .await;
    assert_eq!(repeat_probe.status(), 200, "body: {}", repeat_probe.text());
    let repeat_body: Value = repeat_probe.json();
    assert_eq!(repeat_body["extraction_id"], extraction_id.to_string());
    assert_eq!(repeat_body["extraction_reused"], true);
    queue.assert_pushed_times::<ExtractStatementJob>(1);

    let forced_probe = app
        .post("/w/statement-contract/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "filename": "fresh-read.png",
            "content_type": "image/png",
            "data_base64": png_b64,
            "commit": false,
            "force_re_read": true,
        }))
        .await;
    assert_eq!(forced_probe.status(), 200, "body: {}", forced_probe.text());
    let forced_body: Value = forced_probe.json();
    let forced_extraction_id: Uuid = forced_body["extraction_id"]
        .as_str()
        .expect("forced extraction_id")
        .parse()
        .unwrap();
    assert_ne!(forced_extraction_id, extraction_id);
    assert_eq!(forced_body["extraction_reused"], false);
    queue.assert_pushed_times::<ExtractStatementJob>(2);

    let poll = app
        .get(format!(
            "/w/statement-contract/reconciliations/extractions/{extraction_id}"
        ))
        .acting_as(&owner_user)
        .await;
    assert_eq!(poll.status(), 200, "body: {}", poll.text());
    let poll_body: Value = poll.json();
    assert_eq!(poll_body["extraction_id"], extraction_id.to_string());
    assert_eq!(poll_body["status"], "processing");
    assert_eq!(poll_body["extraction"]["status"], "processing");

    let early_commit = app
        .post("/w/statement-contract/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(early_commit.status(), 409, "body: {}", early_commit.text());

    let completed = read(
        &[page(0, november_page())],
        &[AccountCandidate {
            id: fa_id,
            name: "BPI Corporate Checking".into(),
            account_mask: Some("****4821".into()),
            currency_code: "PHP".into(),
            is_active: true,
        }],
    );
    assert_eq!(completed.status, ExtractionStatus::Completed);
    let stored_result = db::Json(completed);
    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET status = 'completed', result = {stored_result}, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {extraction_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;

    let commit = app
        .post("/w/statement-contract/reconciliations/smart-upload")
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
    assert_eq!(commit_body["extraction_id"], extraction_id.to_string());
    assert_eq!(commit_body["extraction"]["lines"].as_array().unwrap().len(), 2);
    let rec_id: Uuid = commit_body["reconciliation_id"].as_str().unwrap().parse().unwrap();

    let line_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing count"))
    })
    .await?;
    assert_eq!(line_count, 2);
    let stored_line: ContractLineRow = with_admin_context(async move || {
        db::query!(
            "SELECT bbox, page, confidence, extraction_id FROM statement_lines
             WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}
             ORDER BY transaction_date LIMIT 1"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing statement line"))
    })
    .await?;
    assert_eq!(stored_line.bbox, Some(json!([300, 40, 330, 960])));
    assert_eq!(stored_line.page, Some(0));
    assert_eq!(stored_line.extraction_id, Some(extraction_id));
    assert!(stored_line.confidence.is_some());

    let page_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM reconciliation_statement_pages
             WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing page count"))
    })
    .await?;
    assert_eq!(page_count, 1);

    let repeat = app
        .post("/w/statement-contract/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(repeat.status(), 200, "body: {}", repeat.text());
    let repeat_body: Value = repeat.json();
    assert_eq!(repeat_body["reconciliation_id"], rec_id.to_string());
    assert_eq!(repeat_body["created"], false);
    let repeat_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing count"))
    })
    .await?;
    assert_eq!(repeat_count, 2, "repeat extraction commit must not duplicate lines");

    let final_poll = app
        .get(format!(
            "/w/statement-contract/reconciliations/extractions/{extraction_id}"
        ))
        .acting_as(&owner_user)
        .await;
    assert_eq!(final_poll.status(), 200);
    let final_body: Value = final_poll.json();
    assert_eq!(final_body["status"], "completed");
    assert_eq!(final_body["reconciliation_id"], rec_id.to_string());
    assert_eq!(final_body["extraction"]["status"], "completed");

    Ok(())
}

#[laravel::test]
async fn overlapping_same_extraction_commit_requests_are_idempotent(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-concurrent-commit").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let extraction_id = completed_contract_extraction(ws_id, owner, fa_id).await?;

    let first = app
        .post("/w/statement-concurrent-commit/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }));
    let second = app
        .post("/w/statement-concurrent-commit/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }));
    let (first, second) = tokio::join!(first, second);

    assert_eq!(first.status(), 200, "first body: {}", first.text());
    assert_eq!(second.status(), 200, "second body: {}", second.text());
    let first_body: Value = first.json();
    let second_body: Value = second.json();
    assert_eq!(first_body["reconciliation_id"], second_body["reconciliation_id"]);
    assert_eq!(
        [
            first_body["created"].as_bool().unwrap(),
            second_body["created"].as_bool().unwrap()
        ]
        .into_iter()
        .filter(|created| *created)
        .count(),
        1,
        "one commit must win and the serialized follower must reuse its reconciliation"
    );
    let rec_id: Uuid = first_body["reconciliation_id"].as_str().unwrap().parse().unwrap();
    let line_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing count"))
    })
    .await?;
    assert_eq!(
        line_count, 2,
        "overlapping same-extraction commit requests must not duplicate lines"
    );

    Ok(())
}

#[laravel::test]
async fn extraction_commit_locks_the_reconciliation_before_rejecting_existing_statement_lines(
    app: Application,
) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-lock-race").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let extraction_id = completed_contract_extraction(ws_id, owner, fa_id).await?;
    let rec = with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::create(
            ws_id,
            CreateReconciliationInput {
                financial_account_id: fa_id,
                statement_start_date: Date::new(2026, 11, 1).unwrap(),
                statement_end_date: Date::new(2026, 11, 30).unwrap(),
                beginning_balance: Some(Decimal::from(100_000)),
                statement_ending_balance: Decimal::from(103_749),
            },
        )
        .await
    })
    .await?;

    let rec_id = rec.id;
    with_admin_context(async move || {
        db::query!("CREATE EXTENSION IF NOT EXISTS pgrowlocks")
            .statement()
            .await?;
        Ok(())
    })
    .await?;

    let line_id = str::uuid();
    let transaction_date = Date::new(2026, 11, 4).unwrap();
    let description = "Manual existing line".to_string();
    let amount = Decimal::from(100);
    with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO statement_lines (
                 id, workspace_id, reconciliation_id, transaction_date, description,
                 reference, amount, external_id, is_ignored
             )
             VALUES (
                 {line_id}, {ws_id}, {rec_id}, {transaction_date}, {description},
                 NULL, {amount}, 'manual-existing-line', FALSE
             )"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let commit = app
        .post("/w/statement-lock-race/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(commit.status(), 422, "body: {}", commit.text());
    assert!(
        commit.text().contains("already has statement lines"),
        "body: {}",
        commit.text()
    );

    let update_lock_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint
             FROM pgrowlocks('reconciliations') locks
             JOIN reconciliations rec ON rec.ctid = locks.locked_row
             WHERE rec.id = {rec_id}
               AND 'For Update' = ANY(locks.modes)"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing row lock count"))
    })
    .await?;
    assert_eq!(
        update_lock_count, 1,
        "the emptiness rejection must happen only after the reconciliation row is locked"
    );

    Ok(())
}

#[laravel::test]
async fn extraction_commit_recognizes_staged_shaped_external_ids_without_duplicates(
    app: Application,
) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-cross-path").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let extraction_id = completed_contract_extraction(ws_id, owner, fa_id).await?;
    let rec = with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        ReconciliationService::create(
            ws_id,
            CreateReconciliationInput {
                financial_account_id: fa_id,
                statement_start_date: Date::new(2026, 11, 1).unwrap(),
                statement_end_date: Date::new(2026, 11, 30).unwrap(),
                beginning_balance: Some(dec("100000.00")),
                statement_ending_balance: dec("103749.50"),
            },
        )
        .await
    })
    .await?;
    let rec_id = rec.id;

    let first_id = str::uuid();
    let second_id = str::uuid();
    let first_external_id = format!("extraction:{extraction_id}:line:0");
    let second_external_id = format!("extraction:{extraction_id}:line:1");
    let first_bbox = json!([300, 40, 330, 960]);
    let second_bbox = json!([340, 40, 370, 960]);
    let first_date = Date::new(2026, 11, 3).unwrap();
    let second_date = Date::new(2026, 11, 12).unwrap();
    let first_amount = dec("5000.00");
    let second_amount = dec("-1250.50");
    let confidence = dec("0.950");
    with_workspace_context(ws_id, Some(owner), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO statement_lines (
                 id, workspace_id, reconciliation_id, transaction_date, description,
                 reference, amount, external_id, is_ignored, bbox, page, confidence, extraction_id
             )
             VALUES
                 ({first_id}, {ws_id}, {rec_id}, {first_date}, 'Client deposit',
                  NULL, {first_amount}, {first_external_id}, FALSE, {first_bbox}, 0, {confidence}, {extraction_id}),
                 ({second_id}, {ws_id}, {rec_id}, {second_date}, 'MERALCO BILLS PAYMENT',
                  NULL, {second_amount}, {second_external_id}, FALSE, {second_bbox}, 0, {confidence}, {extraction_id})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let commit = app
        .post("/w/statement-cross-path/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(commit.status(), 200, "body: {}", commit.text());
    let body: Value = commit.json();
    assert_eq!(body["reconciliation_id"], rec_id.to_string());
    assert_eq!(body["created"], false);

    #[derive(db::FromRow)]
    struct CrossPathLineCount {
        count: i64,
        missing_evidence: i64,
    }
    let counts: CrossPathLineCount = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint AS count,
                    COUNT(*) FILTER (WHERE bbox IS NULL OR page IS NULL)::bigint AS missing_evidence
             FROM statement_lines
             WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing cross-path line counts"))
    })
    .await?;
    assert_eq!(
        counts.count, 2,
        "exact external-ID recognition must not duplicate cross-path rows"
    );
    assert_eq!(
        counts.missing_evidence, 0,
        "same-extraction bbox/page evidence must survive document refresh"
    );
    Ok(())
}

#[laravel::test]
async fn rejected_and_failed_extractions_cannot_commit(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-terminal-commit").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let extraction_id = completed_contract_extraction(ws_id, owner, fa_id).await?;

    for (status, reason) in [
        (ExtractionStatus::Rejected, "This doesn't look like a bank statement"),
        (ExtractionStatus::Failed, "The statement couldn't be read"),
    ] {
        let mut terminal = read(
            &[page(0, november_page())],
            &[AccountCandidate {
                id: fa_id,
                name: "BPI Corporate Checking".into(),
                account_mask: Some("****4821".into()),
                currency_code: "PHP".into(),
                is_active: true,
            }],
        );
        terminal.status = status;
        terminal.reasons = vec![reason.to_string()];
        let stored_result = db::Json(terminal);
        let status_raw = status.as_str();
        with_admin_context(async move || {
            db::query!("ALTER TABLE statement_extractions DISABLE TRIGGER statement_extractions_terminal_immutability")
                .statement()
                .await?;
            db::query!(
                "UPDATE statement_extractions
                 SET status = {status_raw}, result = {stored_result}, updated_at = now()
                 WHERE workspace_id = {ws_id} AND id = {extraction_id}"
            )
            .update()
            .await?;
            db::query!("ALTER TABLE statement_extractions ENABLE TRIGGER statement_extractions_terminal_immutability")
                .statement()
                .await?;
            Ok(())
        })
        .await?;

        let commit = app
            .post("/w/statement-terminal-commit/reconciliations/smart-upload")
            .acting_as(&owner_user)
            .json(json!({
                "extraction_id": extraction_id,
                "commit": true,
                "auto_match": false,
            }))
            .await;
        assert_eq!(commit.status(), 422, "{status_raw} body: {}", commit.text());
        assert!(commit.text().contains(reason), "{status_raw} body: {}", commit.text());
    }

    Ok(())
}

#[laravel::test]
async fn extraction_contract_enforces_input_and_authentication_boundaries(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-contract-auth").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let missing_id = str::uuid();

    let both = app
        .post("/w/statement-contract-auth/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": missing_id,
            "filename": "s.png",
            "content_type": "image/png",
            "data_base64": "iVBORw0KGgo=",
            "commit": true,
        }))
        .await;
    assert_eq!(both.status(), 422);

    let missing = app
        .post("/w/statement-contract-auth/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": missing_id,
            "commit": true,
        }))
        .await;
    assert_eq!(missing.status(), 404);

    let unauthenticated = app
        .get(format!(
            "/w/statement-contract-auth/reconciliations/extractions/{missing_id}"
        ))
        .await;
    assert!(unauthenticated.status() == 302 || unauthenticated.status() == 401);

    Ok(())
}

#[laravel::test]
async fn committed_unbridged_extraction_evidence_survives_purge_for_bridge_recovery(
    app: Application,
) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-committed-purge").await?;
    let owner = owner_id(ws_id).await?;
    let owner_user = User::find_or_fail(owner as u64).await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();
    let fa_id = create_financial_account(ws_id, owner).await?;
    let extraction_id = completed_contract_extraction(ws_id, owner, fa_id).await?;

    let commit = app
        .post("/w/statement-committed-purge/reconciliations/smart-upload")
        .acting_as(&owner_user)
        .json(json!({
            "extraction_id": extraction_id,
            "commit": true,
            "auto_match": false,
        }))
        .await;
    assert_eq!(commit.status(), 200, "body: {}", commit.text());
    let rec_id: Uuid = commit.json()["reconciliation_id"].as_str().unwrap().parse().unwrap();

    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws_id} AND id = {extraction_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    StatementReading::purge_expired().await?;

    assert!(
        StatementReading::find(ws_id, extraction_id).await?.is_some(),
        "committed extraction rows must be retained for provenance"
    );
    let provenance_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines
             WHERE workspace_id = {ws_id} AND reconciliation_id = {rec_id} AND extraction_id = {extraction_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing provenance count"))
    })
    .await?;
    assert_eq!(provenance_count, 2);
    let artifact_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_extraction_pages
             WHERE workspace_id = {ws_id} AND extraction_id = {extraction_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing artifact count"))
    })
    .await?;
    assert_eq!(
        artifact_count, 1,
        "completed unbridged extraction pages are retained for bridge recovery"
    );
    let original_retained: bool = with_admin_context(async move || {
        db::query!(
            "SELECT file_data IS NOT NULL FROM statement_extractions
             WHERE workspace_id = {ws_id} AND id = {extraction_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing extraction row"))
    })
    .await?;
    assert!(
        original_retained,
        "completed unbridged original upload bytes are retained for bridge recovery"
    );

    Ok(())
}

#[laravel::test]
async fn expired_statement_extractions_are_purged(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "statement-purge").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;
    let owner = owner_id(ws_id).await?;
    let _queue = queue::fake();
    let _http = client::fake().prevent_stray_requests();

    let id = StatementReading::start(
        ws_id,
        owner,
        "purge.png",
        "image/png",
        vec![normalize_image(&png(400, 400))?],
    )
    .await?
    .expect("vision is configured");

    with_admin_context(async move || {
        db::query!(
            "UPDATE statement_extractions
             SET expires_at = now() - interval '1 minute'
             WHERE workspace_id = {ws_id} AND id = {id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;

    StatementReading::purge_expired().await?;
    assert!(StatementReading::find(ws_id, id).await?.is_none());
    let page_count: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM statement_extraction_pages
             WHERE workspace_id = {ws_id} AND extraction_id = {id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing page count"))
    })
    .await?;
    assert_eq!(page_count, 0);

    Ok(())
}
