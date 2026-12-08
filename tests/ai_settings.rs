use app::models::{AiCapabilities, User, WorkspaceRole};
use app::tenancy::with_admin_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::http::client;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use serde_json::{Value, json};

const FAKE_KEY: &str = "sk-test-0123456789abcdefWXYZ";

async fn make_user(name: &str, email: &str) -> laravel::Result<User> {
    let pw = Password::from("AiSettings!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
}

async fn create_workspace(app: &Application, owner: &User, slug: &str) -> Uuid {
    let resp = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": format!("{slug} books"),
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    resp.assert_status(201);
    resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

async fn add_member(ws_id: Uuid, user: &User, role: WorkspaceRole) -> laravel::Result<()> {
    let id = str::uuid();
    let user_id = user.id as i64;
    let role = role.as_str();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({id}, {ws_id}, {user_id}, {role})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

async fn add_openai(app: &Application, owner: &User, slug: &str) -> String {
    let resp = app
        .post(format!("/w/{slug}/ai/connections"))
        .acting_as(owner)
        .json(json!({ "kind": "openai", "label": "OpenAI", "api_key": FAKE_KEY }))
        .await;
    resp.assert_status(201);
    resp.json()["connection_id"].as_str().unwrap().to_string()
}

async fn add_model(app: &Application, owner: &User, slug: &str, connection_id: &str, capabilities: Value) -> String {
    let resp = app
        .post(format!("/w/{slug}/ai/models"))
        .acting_as(owner)
        .json(json!({
            "connection_id": connection_id,
            "model_id": "gpt-4.1-mini",
            "capabilities": capabilities,
            "input_price_per_mtok": "0.40",
        }))
        .await;
    resp.assert_status(201);
    resp.json()["model_id"].as_str().unwrap().to_string()
}

fn openai_reply(content: &str) -> Value {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }],
        "usage": { "prompt_tokens": 900, "completion_tokens": 40 },
    })
}

#[laravel::test]
async fn owner_sets_up_connections_models_defaults_and_budget_without_seeing_keys(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-settings.test").await?;
    let ws_id = create_workspace(&app, &owner, "ai-settings").await;

    let resp = app
        .post("/w/ai-settings/ai/connections")
        .acting_as(&owner)
        .json(json!({ "kind": "openai", "label": "OpenAI", "api_key": FAKE_KEY }))
        .await;
    resp.assert_status(201);
    let body = resp.json();
    assert!(!body.to_string().contains(FAKE_KEY));
    assert!(!body.to_string().contains("api_key_encrypted"));
    assert_eq!(body["connections"][0]["key_mask"], "sk-…WXYZ");
    assert_eq!(body["connections"][0]["status"], "untested");
    let connection_id = body["connection_id"].as_str().unwrap().to_string();

    for base_url in [
        None,
        Some("http://169.254.169.254/v1"),
        Some("https://openrouter.example.test/api/v1?key=1"),
        Some("https://openrouter.example.test/api/v1#fragment"),
    ] {
        app.post("/w/ai-settings/ai/connections")
            .acting_as(&owner)
            .json(json!({ "kind": "openai_compatible", "label": "Free", "base_url": base_url, "api_key": FAKE_KEY }))
            .await
            .assert_status(422);
    }

    let resp = app
        .post("/w/ai-settings/ai/models")
        .acting_as(&owner)
        .json(json!({ "connection_id": connection_id, "model_id": "gpt-4.1-mini", "capabilities": ["text", "telepathy"] }))
        .await;
    resp.assert_status(422);

    let model_id = add_model(&app, &owner, "ai-settings", &connection_id, json!(["text", "vision"])).await;

    app.put("/w/ai-settings/ai/defaults/decision")
        .acting_as(&owner)
        .json(json!({ "model_ids": [model_id] }))
        .await
        .assert_status(422);

    let resp = app
        .put("/w/ai-settings/ai/defaults/vision")
        .acting_as(&owner)
        .json(json!({ "model_ids": [model_id, model_id] }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["defaults"]["vision"], json!([model_id]));
    assert!(AiCapabilities::for_workspace(ws_id).await?.vision);

    let resp = app
        .patch(format!("/w/ai-settings/ai/models/{model_id}"))
        .acting_as(&owner)
        .json(json!({ "capabilities": ["text"], "enabled": true, "input_price_per_mtok": "0.40" }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["defaults"]["vision"], json!([]));
    assert!(!AiCapabilities::for_workspace(ws_id).await?.vision);

    let resp = app
        .patch("/w/ai-settings/ai")
        .acting_as(&owner)
        .json(json!({ "monthly_budget_usd": "25", "monthly_request_cap": 500 }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["budget"]["monthly_budget_usd"], "25.00");
    assert_eq!(resp.json()["budget"]["monthly_request_cap"], 500);

    let resp = app
        .delete(format!("/w/ai-settings/ai/connections/{connection_id}"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["connections"], json!([]));
    assert_eq!(resp.json()["models"], json!([]));
    Ok(())
}

#[laravel::test]
async fn subq_and_systemone_connection_endpoints_validate_and_normalize_base_urls(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-providers.test").await?;
    create_workspace(&app, &owner, "ai-providers").await;

    let resp = app
        .post("/w/ai-providers/ai/connections")
        .acting_as(&owner)
        .json(json!({
            "kind": "subq",
            "label": "SubQ",
            "base_url": "https://attacker.example.test/v1",
            "api_key": FAKE_KEY,
        }))
        .await;
    resp.assert_status(201);
    let body = resp.json();
    assert!(!body.to_string().contains(FAKE_KEY));
    assert_eq!(body["connections"][0]["kind"], "subq");
    assert_eq!(body["connections"][0]["base_url"], Value::Null);

    for base_url in [
        None,
        Some(""),
        Some("http://systemone.example.test"),
        Some("https://system one.example.test"),
        Some("https://systemone.example.test/v1/v1"),
        Some("https://systemone.example.test/v1?next=/systemone"),
        Some("https://systemone.example.test/v1#fragment"),
        Some("https://169.254.169.254"),
    ] {
        app.post("/w/ai-providers/ai/connections")
            .acting_as(&owner)
            .json(json!({
                "kind": "systemone_compatible",
                "label": "System One",
                "base_url": base_url,
                "api_key": FAKE_KEY,
            }))
            .await
            .assert_status(422);
    }

    let resp = app
        .post("/w/ai-providers/ai/connections")
        .acting_as(&owner)
        .json(json!({
            "kind": "systemone_compatible",
            "label": "System One",
            "base_url": "https://systemone.example.test/",
            "api_key": FAKE_KEY,
        }))
        .await;
    resp.assert_status(201);
    let body = resp.json();
    assert!(!body.to_string().contains(FAKE_KEY));
    let connection_id = body["connection_id"].as_str().unwrap().to_string();
    let systemone = body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|connection| connection["id"] == connection_id)
        .unwrap();
    assert_eq!(systemone["base_url"], "https://systemone.example.test");

    let resp = app
        .patch(format!("/w/ai-providers/ai/connections/{connection_id}"))
        .acting_as(&owner)
        .json(json!({ "base_url": "https://systemone.example.test/v1/" }))
        .await;
    resp.assert_status(200);
    let body = resp.json();
    let connection = body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|connection| connection["id"] == connection_id)
        .unwrap();
    assert_eq!(connection["base_url"], "https://systemone.example.test");

    app.patch(format!("/w/ai-providers/ai/connections/{connection_id}"))
        .acting_as(&owner)
        .json(json!({ "base_url": "http://systemone.example.test" }))
        .await
        .assert_status(422);
    Ok(())
}

#[laravel::test]
async fn anthropic_connection_test_lists_conservative_text_and_vision_hints(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@anthropic-discovery.test").await?;
    create_workspace(&app, &owner, "anthropic-discovery").await;

    let resp = app
        .post("/w/anthropic-discovery/ai/connections")
        .acting_as(&owner)
        .json(json!({ "kind": "anthropic", "label": "Anthropic", "api_key": FAKE_KEY }))
        .await;
    resp.assert_status(201);
    let connection_id = resp.json()["connection_id"].as_str().unwrap().to_string();
    let _http = client::fake()
        .with(
            "api.anthropic.com/v1/models*",
            json!({ "data": [
                { "id": "claude-fable-5-2", "display_name": "Claude Fable 5.2" },
                { "id": "claude-mythos-5", "display_name": "Claude Mythos 5" },
                { "id": "claude-mythos-5-2", "display_name": "Claude Mythos 5.2" },
                { "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5" },
                { "id": "claude-sonnet-5-5", "display_name": "Claude Sonnet 5.5" },
                { "id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5" },
                { "id": "claude-sonnet-4-5", "display_name": "Claude Sonnet 4.5" },
                { "id": "claude-opus-4-1", "display_name": "Claude Opus 4.1" },
                { "id": "claude-haiku-4-5", "display_name": "Claude Haiku 4.5" },
                { "id": "claude-3-7-sonnet-20250224", "display_name": "Claude Sonnet 3.7" },
                { "id": "claude-3-5-haiku-20241022", "display_name": "Claude Haiku 3.5" },
                { "id": "claude-3-opus-20240229", "display_name": "Claude Opus 3" },
                { "id": "claude-2.1", "display_name": "Claude 2.1" },
                { "id": "claude-instant-1.2", "display_name": "Claude Instant 1.2" },
                { "id": "unknown-future-model", "display_name": "Unknown Future" }
            ] }),
        )
        .prevent_stray_requests();

    let resp = app
        .post(format!("/w/anthropic-discovery/ai/connections/{connection_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    let body = resp.json();
    assert_eq!(body["ok"], true, "{body}");
    let models = body["models"].as_array().unwrap();
    assert_eq!(models.len(), 15);
    let vision = json!(["text", "vision"]);
    for model in models.iter().take(12) {
        assert_eq!(model["capability_hints"], vision, "model {}", model["id"]);
    }
    for model in models.iter().skip(12) {
        assert_eq!(model["capability_hints"], json!(["text"]), "model {}", model["id"]);
    }
    Ok(())
}

#[laravel::test]
async fn subq_and_systemone_connection_tests_list_models_with_capability_hints(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-discovery.test").await?;
    create_workspace(&app, &owner, "ai-discovery").await;

    let resp = app
        .post("/w/ai-discovery/ai/connections")
        .acting_as(&owner)
        .json(json!({ "kind": "subq", "label": "SubQ", "api_key": FAKE_KEY }))
        .await;
    resp.assert_status(201);
    let subq_id = resp.json()["connection_id"].as_str().unwrap().to_string();
    let _http = client::fake()
        .with(
            "api.subq.ai/v1/models",
            json!({ "data": [
                { "id": "subq-savant-1.4", "name": "Savant" },
                { "id": "subq-snap-1.3", "name": "Snap" },
                { "id": "other-model", "name": "Other" }
            ] }),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-discovery/ai/connections/{subq_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    let body = resp.json();
    let models = body["models"].as_array().unwrap();
    assert_eq!(models[0]["capability_hints"], json!(["text", "vision"]));
    assert_eq!(models[1]["capability_hints"], json!(["decision", "vision"]));
    assert_eq!(models[2]["capability_hints"], json!([]));

    let _http = client::fake()
        .with(
            "api.subq.ai/v1/models",
            client::response().status(401).json(json!({ "error": FAKE_KEY })),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-discovery/ai/connections/{subq_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert!(!resp.json().to_string().contains(FAKE_KEY));
    assert_eq!(resp.json()["ok"], false);
    assert_eq!(resp.json()["error"], "auth");
    assert_eq!(resp.json()["status"], "invalid");

    let resp = app
        .post("/w/ai-discovery/ai/connections")
        .acting_as(&owner)
        .json(json!({
            "kind": "systemone_compatible",
            "label": "System One",
            "base_url": "https://systemone.example.test",
            "api_key": FAKE_KEY,
        }))
        .await;
    resp.assert_status(201);
    let systemone_id = resp.json()["connection_id"].as_str().unwrap().to_string();
    let _http = client::fake()
        .with(
            "systemone.example.test/v1/models",
            json!({ "models": [{ "name": "snap-compatible", "description": "Decision model" }] }),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-discovery/ai/connections/{systemone_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["ok"], true);
    assert_eq!(resp.json()["models"][0]["id"], "snap-compatible");
    assert_eq!(resp.json()["models"][0]["capability_hints"], json!(["decision"]));

    let _http = client::fake()
        .with(
            "systemone.example.test/v1/models",
            client::response().status(401).json(json!({ "error": FAKE_KEY })),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-discovery/ai/connections/{systemone_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert!(!resp.json().to_string().contains(FAKE_KEY));
    assert_eq!(resp.json()["ok"], false);
    assert_eq!(resp.json()["error"], "auth");
    assert_eq!(resp.json()["status"], "invalid");
    Ok(())
}

#[laravel::test]
async fn testing_a_connection_lists_models_and_flags_bad_keys(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-test.test").await?;
    create_workspace(&app, &owner, "ai-test").await;
    let connection_id = add_openai(&app, &owner, "ai-test").await;

    let _http = client::fake()
        .with(
            "api.openai.com/v1/models",
            json!({ "data": [{ "id": "gpt-4.1-mini" }, { "id": "gpt-4.1" }] }),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-test/ai/connections/{connection_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["ok"], true);
    assert_eq!(resp.json()["models"][0]["id"], "gpt-4.1-mini");

    let _http = client::fake()
        .with(
            "api.openai.com/*",
            client::response().status(401).json(json!({ "error": FAKE_KEY })),
        )
        .prevent_stray_requests();
    let resp = app
        .post(format!("/w/ai-test/ai/connections/{connection_id}/test"))
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    assert!(!resp.json().to_string().contains(FAKE_KEY));
    assert_eq!(resp.json()["ok"], false);
    assert_eq!(resp.json()["error"], "auth");
    assert_eq!(resp.json()["status"], "invalid");
    Ok(())
}

#[laravel::test]
async fn verifying_vision_adds_and_removes_the_badge(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-verify.test").await?;
    let ws_id = create_workspace(&app, &owner, "ai-verify").await;
    let connection_id = add_openai(&app, &owner, "ai-verify").await;
    let model_id = add_model(&app, &owner, "ai-verify", &connection_id, json!(["text", "vision"])).await;
    let url = format!("/w/ai-verify/ai/models/{model_id}/verifications");

    let correct = r#"{"code":"K7P3Q","rows":[{"description":"Office rent","amount":"18,500.00"},{"description":"Internet bill","amount":"2,199.00"},{"description":"Client payment","amount":"45,000.00"}]}"#;
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(correct))
        .prevent_stray_requests();
    let resp = app
        .post(&url)
        .acting_as(&owner)
        .json(json!({ "capability": "vision" }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["verification"]["passed"], true);
    assert_eq!(resp.json()["models"][0]["verified_capabilities"], json!(["vision"]));

    let _http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply(r#"{"code":"K7P3Q","rows":[]}"#),
        )
        .prevent_stray_requests();
    let resp = app
        .post(&url)
        .acting_as(&owner)
        .json(json!({ "capability": "vision" }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["verification"]["passed"], false);
    assert_eq!(resp.json()["verification"]["error"], "wrong_answer");
    assert_eq!(resp.json()["models"][0]["verified_capabilities"], json!([]));

    app.post(&url)
        .acting_as(&owner)
        .json(json!({ "capability": "decision" }))
        .await
        .assert_status(422);

    let recorded: i64 = with_admin_context(async move || {
        db::query!(
            "SELECT COUNT(*)::bigint FROM ai_invocations WHERE workspace_id = {ws_id} AND task = 'verify_vision'"
        )
        .select_one_as()
        .await
        .map(Option::unwrap_or_default)
    })
    .await?;
    assert_eq!(recorded, 2);
    Ok(())
}

#[laravel::test]
async fn budget_refusal_keeps_badges_and_disabled_models_leave_chains(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-chain.test").await?;
    create_workspace(&app, &owner, "ai-chain").await;
    let connection_id = add_openai(&app, &owner, "ai-chain").await;
    let primary = add_model(&app, &owner, "ai-chain", &connection_id, json!(["text", "vision"])).await;
    let resp = app
        .post("/w/ai-chain/ai/models")
        .acting_as(&owner)
        .json(json!({ "connection_id": connection_id, "model_id": "gpt-4.1", "capabilities": ["vision"] }))
        .await;
    resp.assert_status(201);
    let fallback = resp.json()["model_id"].as_str().unwrap().to_string();

    let correct = r#"{"code":"K7P3Q","rows":[{"description":"Office rent","amount":"18,500.00"},{"description":"Internet bill","amount":"2,199.00"},{"description":"Client payment","amount":"45,000.00"}]}"#;
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(correct))
        .prevent_stray_requests();
    let verify = format!("/w/ai-chain/ai/models/{primary}/verifications");
    app.post(&verify)
        .acting_as(&owner)
        .json(json!({ "capability": "vision" }))
        .await
        .assert_status(200);
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", client::failed_connection())
        .prevent_stray_requests();
    let resp = app
        .post(&verify)
        .acting_as(&owner)
        .json(json!({ "capability": "vision" }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["verification"]["error"], "unreachable");
    let models = resp.json()["models"].as_array().unwrap().clone();
    let badges = models.iter().find(|m| m["id"] == primary.as_str()).unwrap();
    assert_eq!(badges["verified_capabilities"], json!(["vision"]));

    app.patch("/w/ai-chain/ai")
        .acting_as(&owner)
        .json(json!({ "monthly_request_cap": 2 }))
        .await
        .assert_status(200);
    let resp = app
        .post(&verify)
        .acting_as(&owner)
        .json(json!({ "capability": "vision" }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["verification"]["error"], "budget");
    let models = resp.json()["models"].as_array().unwrap().clone();
    let badges = models.iter().find(|m| m["id"] == primary.as_str()).unwrap();
    assert_eq!(badges["verified_capabilities"], json!(["vision"]));
    let rejected: i64 = with_admin_context(async move || {
        db::query!("SELECT COUNT(*)::bigint FROM ai_invocations WHERE status = 'rejected' AND task = 'verify_vision'")
            .select_one_as()
            .await
            .map(Option::unwrap_or_default)
    })
    .await?;
    assert_eq!(rejected, 1);

    app.put("/w/ai-chain/ai/defaults/vision")
        .acting_as(&owner)
        .json(json!({ "model_ids": [primary, fallback] }))
        .await
        .assert_status(200);
    let resp = app
        .patch(format!("/w/ai-chain/ai/models/{primary}"))
        .acting_as(&owner)
        .json(json!({ "capabilities": ["text", "vision"], "enabled": false }))
        .await;
    resp.assert_status(200);
    assert_eq!(resp.json()["defaults"]["vision"], json!([fallback]));
    app.put("/w/ai-chain/ai/defaults/vision")
        .acting_as(&owner)
        .json(json!({ "model_ids": [fallback] }))
        .await
        .assert_status(200);
    Ok(())
}

#[laravel::test]
async fn updating_a_systemone_base_url_resets_status_and_model_verification(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-systemone-update.test").await?;
    let ws_id = create_workspace(&app, &owner, "ai-systemone-update").await;
    let resp = app
        .post("/w/ai-systemone-update/ai/connections")
        .acting_as(&owner)
        .json(json!({
            "kind": "systemone_compatible",
            "label": "System One",
            "base_url": "https://systemone.example.test/gateway",
            "api_key": FAKE_KEY,
        }))
        .await;
    resp.assert_status(201);
    let body = resp.json();
    let connection_id = body["connection_id"].as_str().unwrap().to_string();
    let connection_uuid: Uuid = connection_id.parse().unwrap();
    assert_eq!(
        body["connections"][0]["base_url"],
        "https://systemone.example.test/gateway"
    );

    let resp = app
        .post("/w/ai-systemone-update/ai/models")
        .acting_as(&owner)
        .json(json!({
            "connection_id": connection_id,
            "model_id": "snap-compatible",
            "capabilities": ["decision"],
        }))
        .await;
    resp.assert_status(201);
    let model_id = resp.json()["model_id"].as_str().unwrap().to_string();
    let model_uuid: Uuid = model_id.parse().unwrap();
    with_admin_context(async move || {
        db::query!("UPDATE ai_connections SET status = 'ok' WHERE workspace_id = {ws_id} AND id = {connection_uuid}")
            .update()
            .await?;
        db::query!(
            "UPDATE ai_models SET verified_capabilities = '[\"decision\"]'::jsonb
             WHERE workspace_id = {ws_id} AND id = {model_uuid}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;

    let resp = app
        .patch(format!("/w/ai-systemone-update/ai/connections/{connection_id}"))
        .acting_as(&owner)
        .json(json!({ "base_url": "https://systemone.example.test/other/v1/" }))
        .await;
    resp.assert_status(200);
    let body = resp.json();
    let connection = body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|connection| connection["id"] == connection_id)
        .unwrap();
    assert_eq!(connection["base_url"], "https://systemone.example.test/other");
    assert_eq!(connection["status"], "untested");
    let model = body["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == model_id)
        .unwrap();
    assert_eq!(model["verified_capabilities"], json!([]));
    Ok(())
}

#[laravel::test]
async fn connection_tests_are_throttled_per_user(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-throttle.test").await?;
    create_workspace(&app, &owner, "ai-throttle").await;
    let connection_id = add_openai(&app, &owner, "ai-throttle").await;
    let _http = client::fake()
        .with(
            "api.openai.com/v1/models",
            json!({ "data": [{ "id": "gpt-4.1-mini" }] }),
        )
        .prevent_stray_requests();
    let url = format!("/w/ai-throttle/ai/connections/{connection_id}/test");
    for _ in 0..10 {
        app.post(&url).acting_as(&owner).await.assert_status(200);
    }
    app.post(&url).acting_as(&owner).await.assert_status(429);
    Ok(())
}

#[laravel::test]
async fn only_owners_and_admins_can_manage_ai_settings(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner", "owner@ai-rbac.test").await?;
    let admin = make_user("Admin", "admin@ai-rbac.test").await?;
    let bookkeeper = make_user("Bookkeeper", "bookkeeper@ai-rbac.test").await?;
    let ws_id = create_workspace(&app, &owner, "ai-rbac").await;
    add_member(ws_id, &admin, WorkspaceRole::Admin).await?;
    add_member(ws_id, &bookkeeper, WorkspaceRole::Bookkeeper).await?;
    let connection_id = add_openai(&app, &owner, "ai-rbac").await;

    app.get("/w/ai-rbac/ai").acting_as(&admin).await.assert_status(200);

    app.get("/w/ai-rbac/ai").acting_as(&bookkeeper).await.assert_status(403);
    app.post("/w/ai-rbac/ai/connections")
        .acting_as(&bookkeeper)
        .json(json!({ "kind": "openai", "label": "Mine", "api_key": FAKE_KEY }))
        .await
        .assert_status(403);
    app.post(format!("/w/ai-rbac/ai/connections/{connection_id}/test"))
        .acting_as(&bookkeeper)
        .await
        .assert_status(403);
    app.put("/w/ai-rbac/ai/defaults/text")
        .acting_as(&bookkeeper)
        .json(json!({ "model_ids": [] }))
        .await
        .assert_status(403);
    app.patch("/w/ai-rbac/ai")
        .acting_as(&bookkeeper)
        .json(json!({ "monthly_budget_usd": "1", "monthly_request_cap": 1 }))
        .await
        .assert_status(403);
    Ok(())
}
