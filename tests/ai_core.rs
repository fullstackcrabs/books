use app::ai::{Ai, AiError, AiRequest, AiTask};
use app::models::{AiCapability, User, encrypt_api_key, mask_api_key};
use app::tenancy::with_admin_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::http::Method;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use serde::Deserialize;
use serde_json::{Value, json};

const FAKE_KEY: &str = "sk-test-0123456789abcdefWXYZ";
const CATEGORIZE: AiTask = AiTask {
    name: "transaction_category",
    capability: AiCapability::Text,
};

#[derive(Debug, Deserialize, PartialEq)]
struct Suggestion {
    category: String,
}

fn suggestion_request() -> AiRequest {
    AiRequest::new("Suggest a category.").text("GRAB*RIDE 245.00").schema(
        "category_suggestion",
        json!({
            "type": "object",
            "properties": { "category": { "type": "string" } },
            "required": ["category"],
            "additionalProperties": false,
        }),
    )
}

fn openai_reply(content: &str) -> Value {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }],
        "usage": { "prompt_tokens": 1200, "completion_tokens": 300 },
    })
}

async fn workspace(app: &Application, slug: &str) -> laravel::Result<Uuid> {
    let pw = Password::from("AiCore!2026");
    let email = format!("{slug}@example.com");
    let owner: User = create!(User {
        name: "AI Core",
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

#[derive(db::FromRow, Debug)]
struct InvocationRow {
    status: String,
    error_class: Option<String>,
    tokens_in: Option<i32>,
    tokens_out: Option<i32>,
    cost: Option<String>,
}

async fn invocations(ws_id: Uuid) -> laravel::Result<Vec<InvocationRow>> {
    with_admin_context(async move || {
        db::query!(
            "SELECT status, error_class, tokens_in, tokens_out, cost_usd::text AS cost
             FROM ai_invocations WHERE workspace_id = {ws_id}"
        )
        .select_as()
        .await
    })
    .await
}

#[laravel::test]
async fn openai_sends_strict_json_schema_and_images_and_records_usage(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-openai").await?;
    let conn = connection(ws_id, "openai", None, true).await?;
    let vision = model(ws_id, conn, "gpt-4.1-mini", json!(["text", "vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;

    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(r#"{"category":"Transportation"}"#),
        )
        .prevent_stray_requests();

    let request = suggestion_request()
        .image("image/png", vec![0x89, b'P', b'N', b'G'])
        .file("receipt.pdf", Some("application/pdf".to_string()), b"%PDF".to_vec());
    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &request)
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Transportation");
    assert_eq!(outcome.model_label, "openai · gpt-4.1-mini");

    http.assert_sent(|request: &Request| {
        let body = request.data();
        request.method() == Method::POST
            && request.has_header("authorization", &format!("Bearer {FAKE_KEY}"))
            && body["model"] == "gpt-4.1-mini"
            && body["response_format"]["type"] == "json_schema"
            && body["response_format"]["json_schema"]["strict"] == true
            && body["messages"][1]["content"][1]["image_url"]["url"] == "data:image/png;base64,iVBORw=="
            && body["messages"][1]["content"][2]["file"]["filename"] == "receipt.pdf"
            && body["messages"][1]["content"][2]["file"]["file_data"] == "data:application/pdf;base64,JVBERg=="
            && body["messages"][1]["content"][2].get("file_data").is_none()
            && body["max_completion_tokens"] == 1024
            && body.get("max_tokens").is_none()
            && body["temperature"] == 0.0
    });

    let rows = invocations(ws_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, "ok");
    assert_eq!((rows[0].tokens_in, rows[0].tokens_out), (Some(1200), Some(300)));
    assert_eq!(rows[0].cost.as_deref(), Some("0.001200"));

    // Reasoning models only accept the default temperature.
    let reasoning = model(ws_id, conn, "o4-mini", json!(["text"])).await?;
    set_default(ws_id, "text", &[reasoning]).await?;
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(r#"{"category":"Transportation"}"#),
        )
        .prevent_stray_requests();
    Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?
        .expect("suggestion");
    http.assert_sent(|request: &Request| {
        let body = request.data();
        body["model"] == "o4-mini" && body["max_completion_tokens"] == 1024 && body.get("temperature").is_none()
    });
    Ok(())
}

#[laravel::test]
async fn compatible_server_without_json_schema_gets_the_schema_in_the_prompt(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-compatible").await?;
    let conn = connection(ws_id, "openai_compatible", Some("https://llm.example.test/v1/"), true).await?;
    let text = model(ws_id, conn, "llama-3.3-70b", json!(["text"])).await?;
    set_default(ws_id, "text", &[text]).await?;

    let http = client::fake()
        .with(
            "llm.example.test/v1/chat/completions",
            client::sequence()
                .push(
                    client::response()
                        .status(400)
                        .json(json!({ "error": "response_format not supported" })),
                )
                .push(openai_reply("```json\n{\"category\":\"Meals\"}\n```")),
        )
        .prevent_stray_requests();

    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Meals");

    http.assert_sent_count(2);
    http.assert_sent(|request: &Request| {
        let body = request.data();
        body["response_format"]["type"] == "json_object"
            && body["max_tokens"] == 1024
            && body["messages"][0]["content"]
                .as_str()
                .is_some_and(|s| s.contains("JSON Schema"))
    });
    Ok(())
}

#[laravel::test]
async fn anthropic_forces_a_tool_call_with_the_schema(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-anthropic").await?;
    let conn = connection(ws_id, "anthropic", None, true).await?;
    let text = model(ws_id, conn, "claude-haiku-4-5", json!(["text", "vision"])).await?;
    set_default(ws_id, "text", &[text]).await?;

    let http = client::fake()
        .with(
            "api.anthropic.com/v1/messages",
            client::sequence()
                .push(json!({
                    "content": [{ "type": "text", "text": "Let me think about" }],
                    "stop_reason": "max_tokens",
                    "usage": { "input_tokens": 90, "output_tokens": 1024 },
                }))
                .push(json!({
                    "content": [{ "type": "tool_use", "name": "emit_result", "input": { "category": "Utilities" } }],
                    "usage": { "input_tokens": 90, "output_tokens": 12 },
                })),
        )
        .prevent_stray_requests();

    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Utilities");

    http.assert_sent(|request: &Request| {
        let body = request.data();
        request.has_header("x-api-key", FAKE_KEY)
            && request.header("authorization").is_none()
            && request.header("anthropic-version").is_some()
            && body["tool_choice"]["name"] == "emit_result"
            && body["temperature"] == 0.0
            && body["tools"][0]["input_schema"]["required"][0] == "category"
    });
    http.assert_sent_count(2);
    let mut usage: Vec<_> = invocations(ws_id)
        .await?
        .into_iter()
        .map(|row| (row.status, row.error_class, row.tokens_out))
        .collect();
    usage.sort();
    assert_eq!(
        usage,
        vec![
            ("error".to_string(), Some("schema_invalid".to_string()), Some(1024)),
            ("ok".to_string(), None, Some(12)),
        ]
    );
    Ok(())
}

#[laravel::test]
async fn anthropic_fable_and_mythos_request_shapes_match_their_model_generation(
    app: Application,
) -> laravel::Result<()> {
    for (slug, model_id, expect_temperature, expect_forced_tool) in [
        ("ai-fable50", "claude-fable-5", false, true),
        ("ai-fable51", "claude-fable-5-1", false, false),
        ("ai-fable52", "claude-fable-5-2", false, false),
        ("ai-fable53", "claude-fable-5-3", false, false),
        ("ai-mythos50", "claude-mythos-5", false, true),
        ("ai-mythos51", "claude-mythos-5-1", false, false),
        ("ai-mythos52", "claude-mythos-5-2", false, false),
        ("ai-haiku55", "claude-haiku-5-5", false, true),
        ("ai-haiku45-shape", "claude-haiku-4-5", true, true),
    ] {
        let ws_id = workspace(&app, slug).await?;
        let conn = connection(ws_id, "anthropic", None, true).await?;
        let text = model(ws_id, conn, model_id, json!(["text"])).await?;
        set_default(ws_id, "text", &[text]).await?;

        let http = client::fake()
            .with(
                "api.anthropic.com/v1/messages",
                json!({
                    "content": [{ "type": "tool_use", "name": "emit_result", "input": { "category": "Utilities" } }],
                    "usage": { "input_tokens": 90, "output_tokens": 12 },
                }),
            )
            .prevent_stray_requests();

        let outcome = Ai::for_workspace(ws_id, None)
            .json::<Suggestion>(CATEGORIZE, &suggestion_request())
            .await?
            .expect("suggestion");
        assert_eq!(outcome.value.category, "Utilities");

        http.assert_sent(|request: &Request| {
            let body = request.data();
            (body["temperature"].is_null() != expect_temperature)
                && if expect_forced_tool {
                    body["tool_choice"]["type"] == "tool" && body["tool_choice"]["name"] == "emit_result"
                } else {
                    body["tool_choice"].is_null()
                        && body["system"]
                            .as_str()
                            .is_some_and(|system| system.contains("Return the result by calling the emit_result tool."))
                }
        });
        http.assert_sent_count(1);
    }
    Ok(())
}

#[laravel::test]
async fn gemini_sends_inline_images_and_a_response_schema(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-gemini").await?;
    let conn = connection(ws_id, "gemini", None, true).await?;
    let vision = model(ws_id, conn, "gemini-2.5-flash", json!(["text", "vision"])).await?;
    set_default(ws_id, "vision", &[vision]).await?;

    let http = client::fake()
        .with(
            "generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent",
            json!({
                "candidates": [{ "content": { "parts": [{ "text": "{\"category\":\"Rent\"}" }] } }],
                "usageMetadata": {
                    "promptTokenCount": 258,
                    "candidatesTokenCount": 9,
                    "thoughtsTokenCount": 40,
                },
            }),
        )
        .prevent_stray_requests();

    let request = suggestion_request().image("image/jpeg", vec![0xff, 0xd8, 0xff]);
    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &request)
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Rent");

    http.assert_sent(|request: &Request| {
        let body = request.data();
        request.has_header("x-goog-api-key", FAKE_KEY)
            && !request.url().contains(FAKE_KEY)
            && body["generationConfig"]["responseMimeType"] == "application/json"
            && body["generationConfig"]["responseJsonSchema"]["type"] == "object"
            && body["contents"][0]["parts"][1]["inline_data"]["mime_type"] == "image/jpeg"
    });
    let rows = invocations(ws_id).await?;
    assert_eq!((rows[0].tokens_in, rows[0].tokens_out), (Some(258), Some(49)));
    Ok(())
}

#[laravel::test]
async fn failures_fall_back_through_the_chain_and_flag_bad_keys(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-fallback").await?;
    let openai = connection(ws_id, "openai", None, true).await?;
    let compatible = connection(ws_id, "openai_compatible", Some("https://free.example.test/v1"), false).await?;
    let anthropic = connection(ws_id, "anthropic", None, true).await?;
    let primary = model(ws_id, openai, "gpt-4.1-mini", json!(["text"])).await?;
    let limited = model(ws_id, compatible, "free-model", json!(["text"])).await?;
    let last = model(ws_id, anthropic, "claude-haiku-4-5", json!(["text"])).await?;
    set_default(ws_id, "text", &[primary, limited, last]).await?;

    let http = client::fake()
        .with(
            "api.openai.com/*",
            client::response().status(401).json(json!({ "error": FAKE_KEY })),
        )
        .with("free.example.test/*", 429)
        .with(
            "api.anthropic.com/*",
            json!({ "content": [{ "type": "tool_use", "name": "emit_result", "input": { "category": "Fees" } }] }),
        )
        .prevent_stray_requests();

    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Fees");
    assert_eq!(outcome.model_label, "anthropic · claude-haiku-4-5");
    // 401 is not retried; 429 gets three attempts before moving on.
    http.assert_sent_count(1 + 3 + 1);

    let mut classes: Vec<_> = invocations(ws_id)
        .await?
        .into_iter()
        .map(|row| (row.status, row.error_class))
        .collect();
    classes.sort();
    assert_eq!(
        classes,
        vec![
            ("error".to_string(), Some("auth".to_string())),
            ("error".to_string(), Some("rate_limited".to_string())),
            ("ok".to_string(), None),
        ]
    );

    let status: Option<String> = with_admin_context(async move || {
        db::query!("SELECT status FROM ai_connections WHERE id = {openai}")
            .scalar()
            .await
    })
    .await?;
    assert_eq!(status.as_deref(), Some("invalid"));
    Ok(())
}

#[laravel::test]
async fn an_invalid_reply_is_repaired_once_before_falling_back(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-repair").await?;
    let openai = connection(ws_id, "openai", None, true).await?;
    let text = model(ws_id, openai, "gpt-4.1-mini", json!(["text"])).await?;
    set_default(ws_id, "text", &[text]).await?;

    let http = client::fake()
        .with(
            "api.openai.com/*",
            client::sequence()
                .push(openai_reply("I think it is transport"))
                .push(openai_reply(r#"{"category":"Transportation"}"#)),
        )
        .prevent_stray_requests();

    let outcome = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?
        .expect("suggestion");
    assert_eq!(outcome.value.category, "Transportation");
    http.assert_sent(|request: &Request| {
        request.data()["messages"][2]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("I think it is transport"))
    });

    let failing = client::fake()
        .with("api.openai.com/*", openai_reply("still not json"))
        .prevent_stray_requests();
    let result = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?;
    assert_eq!(result.unwrap_err(), AiError::SchemaInvalid);
    failing.assert_sent_count(2);

    // Four calls so far; the cap leaves room for the first attempt but not its repair.
    with_admin_context(async move || {
        db::query!("UPDATE workspaces SET ai_monthly_request_cap = 5 WHERE id = {ws_id}")
            .update()
            .await?;
        Ok(())
    })
    .await?;
    let capped = client::fake()
        .with("api.openai.com/*", openai_reply("still not json"))
        .prevent_stray_requests();
    let result = Ai::for_workspace(ws_id, None)
        .json::<Suggestion>(CATEGORIZE, &suggestion_request())
        .await?;
    assert_eq!(result.unwrap_err(), AiError::Budget);
    capped.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn nothing_is_sent_without_a_model_budget_or_a_safe_url(app: Application) -> laravel::Result<()> {
    let ws_id = workspace(&app, "ai-guards").await?;
    let http = client::fake().prevent_stray_requests();
    let ai = Ai::for_workspace(ws_id, None);

    let result = ai.json::<Suggestion>(CATEGORIZE, &suggestion_request()).await?;
    assert_eq!(result.unwrap_err(), AiError::Unconfigured("text"));

    // A text-only model is never used for a request carrying images.
    let openai = connection(ws_id, "openai", None, true).await?;
    let text = model(ws_id, openai, "gpt-4.1-mini", json!(["text"])).await?;
    set_default(ws_id, "text", &[text]).await?;
    set_default(ws_id, "vision", &[text]).await?;
    let with_image = suggestion_request().image("image/png", vec![1, 2, 3]);
    let result = ai.json::<Suggestion>(CATEGORIZE, &with_image).await?;
    assert_eq!(result.unwrap_err(), AiError::Unconfigured("vision"));

    let internal = connection(ws_id, "openai_compatible", Some("https://169.254.169.254/v1"), false).await?;
    let metadata = model(ws_id, internal, "any", json!(["text"])).await?;
    set_default(ws_id, "text", &[metadata]).await?;
    let result = ai.json::<Suggestion>(CATEGORIZE, &suggestion_request()).await?;
    assert!(matches!(result.unwrap_err(), AiError::BlockedUrl(_)));

    set_default(ws_id, "text", &[text]).await?;
    with_admin_context(async move || {
        db::query!("UPDATE workspaces SET ai_monthly_request_cap = 1 WHERE id = {ws_id}")
            .update()
            .await?;
        Ok(())
    })
    .await?;
    let result = ai.json::<Suggestion>(CATEGORIZE, &suggestion_request()).await?;
    assert_eq!(result.unwrap_err(), AiError::Budget);

    http.assert_nothing_sent();
    Ok(())
}
