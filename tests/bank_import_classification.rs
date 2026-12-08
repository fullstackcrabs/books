use app::models::{Account, User, WorkspaceRole, encrypt_api_key, mask_api_key};
use app::tenancy::{with_admin_context, with_workspace_context};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use serde_json::{Map, Value, json};

const SLUG: &str = "bank-import-ai";
const FAKE_KEY: &str = "sk-test-0123456789abcdefWXYZ";

async fn make_user(email: &str) -> User {
    let password = Password::from("BankAi!2026");
    create!(User {
        name: "Bank AI User",
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn create_workspace(app: &Application, owner: &User, slug: &str) -> Uuid {
    let response = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": format!("{slug} Co"),
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb"
        }))
        .await;
    response.assert_status(201);
    response.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

async fn account_id(ws_id: Uuid, user_id: i64, number: &str) -> Uuid {
    let account_number = number.to_string();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let id: Uuid = db::query!(
            "SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = {account_number} LIMIT 1"
        )
        .scalar::<Uuid>()
        .await?
        .expect("account exists");
        Ok(id)
    })
    .await
    .expect("query account")
}

async fn ai_candidates(ws_id: Uuid, user_id: i64, bank_id: Uuid) -> Vec<(String, Uuid, String, String)> {
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let accounts: Vec<Account> = db::query!(
            "SELECT * FROM accounts
             WHERE workspace_id = {ws_id} AND is_active = true AND id != {bank_id}
             ORDER BY account_number, id"
        )
        .select_as()
        .await?;
        Ok(accounts
            .into_iter()
            .enumerate()
            .map(|(index, account)| {
                (
                    format!("acct_{:03}", index + 1),
                    account.id,
                    account.account_number,
                    account.name,
                )
            })
            .collect())
    })
    .await
    .expect("load candidates")
}

async fn connection(ws_id: Uuid, kind: &str, base_url: Option<&str>) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let encrypted = encrypt_api_key(FAKE_KEY)?;
    let mask = mask_api_key(FAKE_KEY);
    let kind = kind.to_string();
    let base_url = base_url.map(str::to_string);
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_connections
                 (id, workspace_id, kind, label, base_url, api_key_encrypted, key_mask, supports_json_schema)
             VALUES ({id}, {ws_id}, {kind}, {kind}, {base_url}, {encrypted}, {mask}, true)"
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

fn probabilities(labels: &[String], chosen: &str, chosen_probability: f64, second_probability: f64) -> Value {
    let second = labels
        .iter()
        .find(|label| label.as_str() != chosen)
        .expect("at least two labels")
        .clone();
    let mut probabilities = Map::new();
    for label in labels {
        let value = if label == chosen {
            chosen_probability
        } else if *label == second {
            second_probability
        } else {
            0.001
        };
        probabilities.insert(label.clone(), json!(value));
    }
    Value::Object(probabilities)
}

fn choice_answer(
    labels: &[String],
    choice: &str,
    confidence: f64,
    chosen_probability: f64,
    second_probability: f64,
) -> Value {
    json!({
        "type": "choice",
        "choice": choice,
        "confidence": confidence,
        "probabilities": probabilities(labels, choice, chosen_probability, second_probability),
    })
}

fn decision_response(answers: Vec<(String, Value)>) -> Value {
    json!({
        "model": "subq-snap-test",
        "usage": { "input_tokens": 120, "output_tokens": 24 },
        "answers": Value::Object(answers.into_iter().collect::<Map<String, Value>>()),
    })
}

fn row(row: usize, description: &str) -> Value {
    json!({
        "row": row,
        "date": "2026-12-01",
        "amount": "1500.25",
        "description": description,
        "reference": format!("SYN-REF-{row:03}"),
        "party": "Synthetic Counterparty"
    })
}

fn import_payload(bank_id: Uuid, expense_id: Uuid, rows: Value) -> Value {
    json!({
        "bank_account_id": bank_id,
        "default_category_id": expense_id,
        "date_format": "YYYY-MM-DD",
        "positive_is_inflow": true,
        "rows": rows,
    })
}

#[laravel::test]
async fn validation_suggests_review_only_category_and_commit_remains_uninfluenced(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("bank-ai-owner@example.com").await;
    let ws_id = create_workspace(&app, &owner, SLUG).await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;
    let _revenue_id = account_id(ws_id, owner_id, "40100").await;

    with_admin_context(async move || {
        db::query!(
            "UPDATE accounts SET is_active = false, name = 'Inactive Unique Account'
             WHERE workspace_id = {ws_id} AND account_number = '40100'"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;

    let other_ws = create_workspace(&app, &owner, "bank-ai-other").await;
    with_admin_context(async move || {
        db::query!(
            "UPDATE accounts SET name = 'Cross Tenant Should Not Appear'
             WHERE workspace_id = {other_ws} AND account_number = '60100'"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;

    let openai_conn = connection(ws_id, "openai", None).await?;
    let openai_model = model(ws_id, openai_conn, "openai-decision", json!(["decision"])).await?;
    let subq_conn = connection(ws_id, "subq", None).await?;
    let subq_model = model(ws_id, subq_conn, "subq-snap-test", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[openai_model, subq_model]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let (target_label, target_id, target_number, target_name) = candidates
        .iter()
        .find(|(_, id, _, _)| *id == expense_id)
        .expect("expense candidate")
        .clone();
    let mut labels: Vec<String> = candidates.iter().map(|(label, _, _, _)| label.clone()).collect();
    labels.push("no_confident_match".to_string());

    let answer = choice_answer(&labels, &target_label, 0.94, 0.93, 0.05);
    let http = client::fake()
        .with(
            "api.subq.ai/v1/systemone",
            decision_response(vec![("row_1".to_string(), answer)]),
        )
        .prevent_stray_requests();

    let mut explicit = row(2, "Explicit category row");
    explicit["category_id"] = json!(expense_id);
    let payload = import_payload(
        bank_id,
        expense_id,
        json!([
            row(1, "Synthetic office supplies"),
            explicit,
            json!({"row":3,"date":"not-a-date","amount":"10.00","description":"Invalid date row","reference":"SYN-REF-003","party":"Synthetic Counterparty"})
        ]),
    );
    let response = app
        .post(format!("/w/{SLUG}/transactions/import/bank/validate"))
        .acting_as(&owner)
        .json(payload)
        .await;
    response.assert_status(200);
    let body: Value = response.json();

    let suggestion = &body["rows"][0]["category_suggestion"];
    assert_eq!(suggestion["status"], "suggested");
    assert_eq!(suggestion["account_id"], target_id.to_string());
    assert_eq!(suggestion["account_number"], target_number);
    assert_eq!(suggestion["account_name"], target_name);
    assert_eq!(suggestion["account_type"], "expense");
    assert_eq!(suggestion["confidence"], 0.94);
    assert!(suggestion["invocation_id"].is_string());
    assert_eq!(suggestion["model_label"], "subq · subq-snap-test");
    assert!(body["rows"][1].get("category_suggestion").is_none());

    http.assert_sent_count(1);
    http.assert_sent(|request: &Request| {
        let data = request.data();
        let serialized = data.to_string();
        data["questions"]["row_1"].is_object()
            && data["questions"].as_object().unwrap().len() == 1
            && data["questions"]["row_1"]["type"] == "choice"
            && data["questions"]["row_1"]["criteria"]["acct_001"]
                .as_str()
                .unwrap()
                .starts_with("10100 ·")
            && data["state"][0]["amount"].is_string()
            && data["state"][0]["row"] == 1
            && data["state"][0]["amount"] == "1500.25"
            && data["state"][0]["direction"] == "bank_inflow"
            && data["state"][0]["offset_side"] == "credit"
            && !serialized.contains(&bank_id.to_string())
            && !serialized.contains(&expense_id.to_string())
            && !serialized.contains("10200 ·")
            && !serialized.contains("Inactive Unique Account")
            && !serialized.contains("Cross Tenant Should Not Appear")
    });

    let (invocation_count, journal_count): (i64, i64) = with_admin_context(async move || {
        let invocations: i64 = db::query!(
            "SELECT COUNT(*) FROM ai_invocations WHERE workspace_id = {ws_id} AND task = 'bank_import_classification'"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        let journals: i64 =
            db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id} AND source = 'import'")
                .scalar()
                .await?
                .unwrap_or(0);
        Ok((invocations, journals))
    })
    .await?;
    assert_eq!(
        invocation_count, 2,
        "unsupported OpenAI fallback plus successful SubQ attempt"
    );
    assert_eq!(journal_count, 0);

    let commit = app
        .post(format!("/w/{SLUG}/transactions/import/bank/commit"))
        .acting_as(&owner)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": expense_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "post": true,
            "rows": [row(1, "Synthetic office supplies")]
        }))
        .await;
    commit.assert_status(200);
    assert_eq!(commit.json()["imported"], 1);
    http.assert_sent_count(1);

    Ok(())
}

#[laravel::test]
async fn threshold_margin_no_confident_and_refusal_abstain_without_blocking_validation(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("bank-ai-policy@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-policy").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;
    let conn = connection(ws_id, "subq", None).await?;
    let model_id = model(ws_id, conn, "subq-snap-test", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[model_id]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let target = candidates[0].0.clone();
    let mut labels: Vec<String> = candidates.iter().map(|(label, _, _, _)| label.clone()).collect();
    labels.push("no_confident_match".to_string());
    let answers = vec![
        ("row_1".to_string(), choice_answer(&labels, &target, 0.89, 0.90, 0.05)),
        ("row_2".to_string(), choice_answer(&labels, &target, 0.95, 0.50, 0.45)),
        (
            "row_3".to_string(),
            choice_answer(&labels, "no_confident_match", 0.99, 0.97, 0.01),
        ),
        (
            "row_4".to_string(),
            json!({"type":"refusal","reason":"Not enough evidence"}),
        ),
    ];
    let http = client::fake()
        .with("api.subq.ai/v1/systemone", decision_response(answers))
        .prevent_stray_requests();

    let mut outflow = row(2, "unclear margin");
    outflow["amount"] = json!("-25.00");
    let rows = json!([row(1, "low confidence"), outflow, row(3, "no match"), row(4, "refusal")]);
    let response = app
        .post("/w/bank-ai-policy/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(bank_id, expense_id, rows))
        .await;
    response.assert_status(200);
    let body: Value = response.json();
    assert_eq!(body["valid_count"], 4);
    assert_eq!(body["rows"][0]["category_suggestion"]["status"], "abstained");
    assert_eq!(
        body["rows"][0]["category_suggestion"]["reason"],
        "below_confidence_threshold"
    );
    assert_eq!(body["rows"][0]["category_suggestion"]["confidence"], 0.89);
    assert_eq!(body["rows"][1]["category_suggestion"]["reason"], "unclear_margin");
    assert_eq!(body["rows"][2]["category_suggestion"]["reason"], "no_confident_match");
    assert_eq!(body["rows"][3]["category_suggestion"]["reason"], "provider_refusal");
    assert!(body["rows"].as_array().unwrap().iter().all(|row| row["valid"] == true));
    http.assert_sent(|request: &Request| {
        request.data()["state"][1]["direction"] == "bank_outflow"
            && request.data()["state"][1]["offset_side"] == "debit"
            && request.data()["state"][1]["amount"] == "25.00"
    });
    Ok(())
}

#[laravel::test]
async fn rows_chunk_into_decision_batches_of_twenty_five(app: Application) -> laravel::Result<()> {
    let owner = make_user("bank-ai-chunk@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-chunk").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;
    let conn = connection(ws_id, "subq", None).await?;
    let model_id = model(ws_id, conn, "subq-snap-test", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[model_id]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let target = candidates
        .iter()
        .find(|(_, id, _, _)| *id == expense_id)
        .expect("expense candidate")
        .0
        .clone();
    let mut labels: Vec<String> = candidates.iter().map(|(label, _, _, _)| label.clone()).collect();
    labels.push("no_confident_match".to_string());
    let answers = (1..=26)
        .map(|index| {
            (
                format!("row_{index}"),
                choice_answer(&labels, &target, 0.94, 0.93, 0.05),
            )
        })
        .collect::<Vec<_>>();
    let http = client::fake()
        .with("api.subq.ai/v1/systemone", decision_response(answers))
        .prevent_stray_requests();

    let rows = (1..=26)
        .map(|index| row(index, &format!("Synthetic row {index}")))
        .collect::<Vec<_>>();
    let response = app
        .post("/w/bank-ai-chunk/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(bank_id, expense_id, Value::Array(rows)))
        .await;
    response.assert_status(200);
    let body: Value = response.json();
    assert_eq!(body["valid_count"], 26);
    assert!(
        body["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["category_suggestion"]["status"] == "suggested")
    );
    http.assert_sent_count(2);
    http.assert_sent(|request: &Request| {
        let data = request.data();
        let questions = data["questions"].as_object().unwrap();
        questions.len() == 25
            && questions.contains_key("row_1")
            && questions.contains_key("row_25")
            && !questions.contains_key("row_26")
    });
    http.assert_sent(|request: &Request| {
        let data = request.data();
        let questions = data["questions"].as_object().unwrap();
        questions.len() == 1 && !questions.contains_key("row_1") && questions.contains_key("row_26")
    });
    Ok(())
}

#[laravel::test]
async fn unconfigured_and_budget_exhausted_ai_are_nonblocking(app: Application) -> laravel::Result<()> {
    let owner = make_user("bank-ai-unconfigured@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-unconfigured").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;

    let response = app
        .post("/w/bank-ai-unconfigured/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(bank_id, expense_id, json!([row(1, "No AI configured")])))
        .await;
    response.assert_status(200);
    let body: Value = response.json();
    assert_eq!(body["rows"][0]["valid"], true);
    assert_eq!(body["rows"][0]["category_suggestion"]["status"], "unavailable");
    assert_eq!(body["rows"][0]["category_suggestion"]["reason"], "ai_unconfigured");

    let conn = connection(ws_id, "subq", None).await?;
    let model_id = model(ws_id, conn, "subq-snap-test", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[model_id]).await?;
    with_admin_context(async move || {
        db::query!(
            "UPDATE workspaces SET ai_monthly_request_cap = 0
             WHERE id = {ws_id}"
        )
        .statement()
        .await?;
        Ok(())
    })
    .await?;

    let response = app
        .post("/w/bank-ai-unconfigured/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(bank_id, expense_id, json!([row(1, "Budget exhausted")])))
        .await;
    response.assert_status(200);
    let body: Value = response.json();
    assert_eq!(body["rows"][0]["valid"], true);
    assert_eq!(body["rows"][0]["category_suggestion"]["status"], "unavailable");
    assert_eq!(body["rows"][0]["category_suggestion"]["reason"], "budget_exhausted");
    Ok(())
}

#[laravel::test]
async fn structured_text_provider_classifies_when_native_decision_is_unsupported(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("bank-ai-anthropic@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-anthropic").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;

    let openai_conn = connection(ws_id, "openai", None).await?;
    let openai_model = model(ws_id, openai_conn, "gpt-5.2", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[openai_model]).await?;
    let anthropic_conn = connection(ws_id, "anthropic", None).await?;
    let anthropic_model = model(ws_id, anthropic_conn, "claude-sonnet-5-5", json!(["text"])).await?;
    set_default(ws_id, "text", &[anthropic_model]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let target = candidates
        .iter()
        .find(|(_, id, _, _)| *id == expense_id)
        .expect("expense candidate")
        .0
        .clone();
    let reply = json!({
        "content": [{
            "type": "tool_use",
            "name": "emit_result",
            "input": {
                "answers": [{
                    "row": 1,
                    "choice": target,
                    "confidence": 0.93,
                    "choice_probability": 0.92,
                    "runner_up_probability": 0.04
                }]
            }
        }],
        "usage": { "input_tokens": 900, "output_tokens": 90 }
    });
    let http = client::fake()
        .with("api.anthropic.com/v1/messages", reply)
        .prevent_stray_requests();

    let response = app
        .post("/w/bank-ai-anthropic/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(
            bank_id,
            expense_id,
            json!([row(1, "Synthetic office supplies")]),
        ))
        .await;
    response.assert_status(200);
    let body: Value = response.json();
    let suggestion = &body["rows"][0]["category_suggestion"];
    assert_eq!(suggestion["status"], "suggested");
    assert_eq!(suggestion["account_id"], expense_id.to_string());
    assert_eq!(suggestion["confidence"], 0.93);
    assert_eq!(suggestion["model_label"], "anthropic · claude-sonnet-5-5");
    http.assert_sent_count(1);
    http.assert_sent(|request: &Request| {
        let data = request.data();
        data.get("temperature").is_none()
            && data.get("tool_choice").is_none()
            && data["system"]
                .as_str()
                .is_some_and(|system| system.contains("emit_result"))
            && data["model"] == "claude-sonnet-5-5"
            && data["messages"][0]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("acct_001") && text.contains("Synthetic office supplies"))
    });
    Ok(())
}

#[laravel::test]
async fn structured_duplicate_rows_boundaries_and_invalid_answers_fail_closed(app: Application) -> laravel::Result<()> {
    let owner = make_user("bank-ai-structured-defense@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-structured-defense").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;

    let openai_conn = connection(ws_id, "openai", None).await?;
    let openai_model = model(ws_id, openai_conn, "gpt-5.2", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[openai_model]).await?;
    let anthropic_conn = connection(ws_id, "anthropic", None).await?;
    let anthropic_model = model(ws_id, anthropic_conn, "claude-haiku-5-5", json!(["text"])).await?;
    set_default(ws_id, "text", &[anthropic_model]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let target = candidates
        .iter()
        .find(|(_, id, _, _)| *id == expense_id)
        .expect("expense candidate")
        .0
        .clone();
    let reply = json!({
        "content": [{
            "type": "tool_use",
            "name": "emit_result",
            "input": {
                "answers": [
                    {"row": 1, "choice": "acct_999", "confidence": 0.99, "choice_probability": 0.98, "runner_up_probability": 0.01},
                    {"row": 1, "choice": target.clone(), "confidence": 0.99, "choice_probability": 0.98, "runner_up_probability": 0.01},
                    {"row": 2, "choice": target.clone(), "confidence": 1.2, "choice_probability": 0.98, "runner_up_probability": 0.01},
                    {"row": 3, "choice": target.clone(), "confidence": 0.94, "choice_probability": 0.93, "runner_up_probability": 0.04},
                    {"row": 5, "choice": target.clone(), "confidence": 0.90, "choice_probability": 0.90, "runner_up_probability": 0.80},
                    {"row": 6, "choice": "acct_999", "confidence": 0.99, "choice_probability": 0.98, "runner_up_probability": 0.01}
                ]
            }
        }],
        "usage": { "input_tokens": 900, "output_tokens": 90 }
    });
    let _http = client::fake()
        .with("api.anthropic.com/v1/messages", reply)
        .prevent_stray_requests();

    let response = app
        .post("/w/bank-ai-structured-defense/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(
            bank_id,
            expense_id,
            json!([
                row(1, "duplicate row answers"),
                row(2, "invalid confidence"),
                row(3, "valid answer"),
                row(4, "missing answer"),
                row(5, "exact policy boundary"),
                row(6, "unknown candidate")
            ]),
        ))
        .await;
    response.assert_status(200);
    let rows = response.json()["rows"].clone();
    assert_eq!(rows[0]["category_suggestion"]["reason"], "malformed_answer");
    assert_eq!(rows[1]["category_suggestion"]["reason"], "malformed_answer");
    assert_eq!(rows[2]["category_suggestion"]["status"], "suggested");
    assert_eq!(rows[3]["category_suggestion"]["reason"], "missing_answer");
    assert_eq!(rows[4]["category_suggestion"]["status"], "suggested");
    assert_eq!(rows[5]["category_suggestion"]["reason"], "candidate_mismatch");
    Ok(())
}

#[laravel::test]
async fn native_schema_invalid_decision_falls_back_to_structured_text(app: Application) -> laravel::Result<()> {
    let owner = make_user("bank-ai-native-schema@example.com").await;
    let ws_id = create_workspace(&app, &owner, "bank-ai-native-schema").await;
    let owner_id = owner.id as i64;
    let bank_id = account_id(ws_id, owner_id, "10200").await;
    let expense_id = account_id(ws_id, owner_id, "60100").await;

    let subq_conn = connection(ws_id, "subq", None).await?;
    let subq_model = model(ws_id, subq_conn, "subq-snap-test", json!(["decision"])).await?;
    set_default(ws_id, "decision", &[subq_model]).await?;
    let anthropic_conn = connection(ws_id, "anthropic", None).await?;
    let anthropic_model = model(ws_id, anthropic_conn, "claude-haiku-5-5", json!(["text"])).await?;
    set_default(ws_id, "text", &[anthropic_model]).await?;

    let candidates = ai_candidates(ws_id, owner_id, bank_id).await;
    let target = candidates
        .iter()
        .find(|(_, id, _, _)| *id == expense_id)
        .expect("expense candidate")
        .0
        .clone();
    let reply = json!({
        "content": [{
            "type": "tool_use",
            "name": "emit_result",
            "input": {
                "answers": [{"row": 1, "choice": target, "confidence": 0.94, "choice_probability": 0.93, "runner_up_probability": 0.04}]
            }
        }],
        "usage": { "input_tokens": 900, "output_tokens": 90 }
    });
    let http = client::fake()
        .with("api.subq.ai/v1/systemone", decision_response(vec![]))
        .with("api.anthropic.com/v1/messages", reply)
        .prevent_stray_requests();

    let response = app
        .post("/w/bank-ai-native-schema/transactions/import/bank/validate")
        .acting_as(&owner)
        .json(import_payload(
            bank_id,
            expense_id,
            json!([row(1, "fallback after invalid native schema")]),
        ))
        .await;
    response.assert_status(200);
    let suggestion = &response.json()["rows"][0]["category_suggestion"];
    assert_eq!(suggestion["status"], "suggested");
    assert_eq!(suggestion["model_label"], "anthropic · claude-haiku-5-5");
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn validate_endpoint_retains_authorization_and_json_contract(app: Application) -> laravel::Result<()> {
    let owner = make_user("bank-ai-auth-owner@example.com").await;
    create_workspace(&app, &owner, "bank-ai-auth").await;

    let unauthenticated = app
        .post("/w/bank-ai-auth/transactions/import/bank/validate")
        .json(json!({}))
        .await;
    unauthenticated.assert_status(401);

    let wrong_content_type = app
        .post("/w/bank-ai-auth/transactions/import/bank/validate")
        .acting_as(&owner)
        .header("content-type", "text/plain")
        .body(br#"{"rows":[]}"#.to_vec())
        .await;
    wrong_content_type.assert_status(415);
    assert_eq!(
        wrong_content_type.header("content-type"),
        Some("application/json"),
        "errors remain JSON content negotiated"
    );
    Ok(())
}
