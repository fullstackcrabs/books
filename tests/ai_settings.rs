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

    for base_url in [None, Some("http://169.254.169.254/v1")] {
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
