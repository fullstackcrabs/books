use app::jobs::ExtractStatementJob;
use app::models::{User, encrypt_api_key, mask_api_key};
use app::statement_reading::extraction::{
    AccountCandidate, Confidence, ExtractionStatus, PageInput, PageReading, StatementExtraction, assemble, parse_money,
    valid_bbox,
};
use app::statement_reading::{StatementReading, normalize_image};
use app::tenancy::with_admin_context;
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
