use app::models::User;
use app::tenancy::with_admin_context;
use app::webhooks::sign_payload;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::testing::MakesHttpRequests;
use laravel::time::Timestamp;
use serde_json::json;

async fn make_user(email: &str) -> User {
    let password = Password::from("ContentNegotiationPass!2026");
    create!(User {
        name: "Content Negotiation User",
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn create_workspace(app: &Application, user: &User, slug: &str) {
    app.post("/workspaces")
        .acting_as(user)
        .json(json!({
            "name": "Negotiation Co",
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await
        .assert_status(201);
}

async fn count_rows(table: &str) -> i64 {
    with_admin_context(async move || match table {
        "workspaces" => db::query!("SELECT COUNT(*) FROM workspaces").scalar::<i64>().await,
        "webhook_endpoints" => {
            db::query!("SELECT COUNT(*) FROM webhook_endpoints")
                .scalar::<i64>()
                .await
        }
        _ => panic!("unsupported count table"),
    })
    .await
    .expect("count rows")
    .unwrap_or(0)
}

async fn timezone_for_slug(slug: &str) -> String {
    let slug = slug.to_string();
    with_admin_context(async move || {
        db::query!("SELECT timezone FROM workspaces WHERE slug = {slug}")
            .scalar::<String>()
            .await
    })
    .await
    .expect("workspace timezone")
    .expect("workspace exists")
}

fn json_body(bytes: &'static [u8]) -> Vec<u8> {
    bytes.to_vec()
}

fn assert_json_content_type(response: &laravel::testing::TestResponse) {
    assert!(
        response
            .header("content-type")
            .unwrap_or_default()
            .starts_with("application/json"),
        "expected JSON response, got {:?}",
        response.header("content-type")
    );
}

fn multipart_png() -> (String, Vec<u8>) {
    let boundary = "NEGOTIATIONBOUNDARY";
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"statement.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[laravel::test]
async fn validated_json_actions_use_json_errors_and_reject_wrong_content_types(
    app: Application,
) -> laravel::Result<()> {
    let owner = make_user("validated-owner@example.com").await;

    let malformed = app
        .post("/auth/register")
        .header("content-type", "application/json")
        .body(json_body(br#"{"name":"broken""#))
        .await;
    malformed.assert_status(400);
    assert_json_content_type(&malformed);

    let malformed_html_accept = app
        .post("/auth/register")
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .body(json_body(br#"{"name":"broken""#))
        .await;
    malformed_html_accept.assert_status(400);
    assert_json_content_type(&malformed_html_accept);

    let malformed_json_accept = app
        .post("/auth/register")
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(json_body(br#"{"name":"broken""#))
        .await;
    malformed_json_accept.assert_status(400);
    assert_json_content_type(&malformed_json_accept);

    let schema_invalid = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(json_body(br#"{}"#))
        .await;
    schema_invalid.assert_status(422);
    assert_json_content_type(&schema_invalid);

    let schema_invalid_html_accept = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .body(json_body(br#"{}"#))
        .await;
    schema_invalid_html_accept.assert_status(422);
    assert_json_content_type(&schema_invalid_html_accept);

    let missing_content_type = app
        .post("/workspaces")
        .acting_as(&owner)
        .body(json_body(br#"{"name":"Missing CT Co","slug":"missing-ct-co"}"#))
        .await;
    missing_content_type.assert_status(415);
    assert_json_content_type(&missing_content_type);

    let wrong_content_type = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "text/plain")
        .body(json_body(br#"{"name":"Wrong CT Co","slug":"wrong-ct-co"}"#))
        .await;
    wrong_content_type.assert_status(415);
    assert_json_content_type(&wrong_content_type);
    assert_eq!(count_rows("workspaces").await, 0);

    let success_without_accept = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(json_body(br#"{"name":"No Accept Co","slug":"no-accept-co"}"#))
        .await;
    success_without_accept.assert_status(201);
    assert_json_content_type(&success_without_accept);

    let success_html_accept = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .body(json_body(br#"{"name":"HTML Accept Co","slug":"html-accept-co"}"#))
        .await;
    success_html_accept.assert_status(201);
    assert_json_content_type(&success_html_accept);

    let xhr_only_validation = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "*/*")
        .header("x-requested-with", "XMLHttpRequest")
        .body(json_body(br#"{}"#))
        .await;
    xhr_only_validation.assert_status(422);
    assert_json_content_type(&xhr_only_validation);

    let inertia_validation = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "*/*")
        .header("x-requested-with", "XMLHttpRequest")
        .header("x-inertia", "true")
        .body(json_body(br#"{}"#))
        .await;
    assert!(
        inertia_validation.status() == 302 || inertia_validation.status() == 303,
        "Inertia validation failure should redirect, got {}",
        inertia_validation.status()
    );

    let incomplete_inertia = app
        .post("/workspaces")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "*/*")
        .header("x-inertia", "true")
        .body(json_body(br#"{}"#))
        .await;
    incomplete_inertia.assert_status(400);
    assert_json_content_type(&incomplete_inertia);
    assert!(incomplete_inertia.header("location").is_none());

    Ok(())
}

#[laravel::test]
async fn optional_update_cannot_noop_from_wrong_content_type(app: Application) -> laravel::Result<()> {
    let owner = make_user("settings-owner@example.com").await;
    create_workspace(&app, &owner, "settings-negotiation-co").await;

    let missing = app
        .patch("/w/settings-negotiation-co/settings")
        .acting_as(&owner)
        .body(json_body(br#"{"timezone":"Asia/Singapore"}"#))
        .await;
    missing.assert_status(415);
    assert_json_content_type(&missing);

    let wrong = app
        .patch("/w/settings-negotiation-co/settings")
        .acting_as(&owner)
        .header("content-type", "text/plain")
        .body(json_body(br#"{"timezone":"Asia/Singapore"}"#))
        .await;
    wrong.assert_status(415);
    assert_json_content_type(&wrong);

    assert_eq!(timezone_for_slug("settings-negotiation-co").await, "Asia/Manila");

    let domain_invalid = app
        .patch("/w/settings-negotiation-co/settings")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .body(json_body(br#"{"timezone":"Invalid/Zone"}"#))
        .await;
    domain_invalid.assert_status(422);
    assert_json_content_type(&domain_invalid);

    let valid = app
        .patch("/w/settings-negotiation-co/settings")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(json_body(br#"{"timezone":"Asia/Singapore"}"#))
        .await;
    valid.assert_status(200);
    assert_eq!(valid.json()["workspace"]["timezone"], "Asia/Singapore");

    Ok(())
}

#[laravel::test]
async fn manual_json_endpoints_require_json_content_type_without_side_effects(app: Application) -> laravel::Result<()> {
    let owner = make_user("manual-owner@example.com").await;
    create_workspace(&app, &owner, "manual-negotiation-co").await;
    let before = count_rows("webhook_endpoints").await;
    let payload = br#"{"url":"https://example.com/hooks/books","events":["journal.posted"]}"#;

    let missing = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .body(payload.to_vec())
        .await;
    missing.assert_status(415);
    assert_json_content_type(&missing);

    let wrong = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .header("content-type", "text/plain")
        .body(payload.to_vec())
        .await;
    wrong.assert_status(415);
    assert_json_content_type(&wrong);
    assert_eq!(count_rows("webhook_endpoints").await, before);

    let malformed = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(br#"{"url":"broken""#.to_vec())
        .await;
    malformed.assert_status(400);
    assert_json_content_type(&malformed);

    let schema_invalid = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .body(br#"{"url":"https://example.com/hooks/books","events":"journal.posted"}"#.to_vec())
        .await;
    schema_invalid.assert_status(422);
    assert_json_content_type(&schema_invalid);

    let form = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .form([("url", "https://example.com/hooks/books"), ("events", "journal.posted")])
        .await;
    form.assert_status(415);
    assert_json_content_type(&form);
    assert_eq!(count_rows("webhook_endpoints").await, before);

    let valid = app
        .post("/w/manual-negotiation-co/webhooks")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(payload.to_vec())
        .await;
    valid.assert_status(201);
    assert_json_content_type(&valid);
    assert_eq!(count_rows("webhook_endpoints").await, before + 1);

    Ok(())
}

#[laravel::test]
async fn inbound_webhook_splits_syntax_from_schema_and_allows_signed_raw_json(app: Application) -> laravel::Result<()> {
    unsafe {
        std::env::set_var("BOOKS_INBOUND_WEBHOOK_SECRET", "content_negotiation_secret");
    }

    let malformed = r#"{"event_id":"evt_negotiation_bad","event_type":"tax.filed""#;
    let malformed_signature = sign_payload("content_negotiation_secret", Timestamp::now().as_second(), malformed);
    let malformed_response = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .header("content-type", "application/json")
        .header("x-books-signature", malformed_signature)
        .body(malformed)
        .await;
    malformed_response.assert_status(400);
    assert_json_content_type(&malformed_response);

    let schema_invalid = r#"{"event_id":"evt_negotiation_schema","data":{}}"#;
    let schema_signature = sign_payload(
        "content_negotiation_secret",
        Timestamp::now().as_second(),
        schema_invalid,
    );
    let schema_response = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .header("content-type", "application/json")
        .header("x-books-signature", schema_signature)
        .body(schema_invalid)
        .await;
    schema_response.assert_status(422);
    assert_json_content_type(&schema_response);

    for (event_id, content_type) in [
        ("evt_negotiation_no_ct", None),
        ("evt_negotiation_text_plain", Some("text/plain")),
    ] {
        let body = format!(r#"{{"event_id":"{event_id}","event_type":"tax.filed","data":{{"form":"2550Q"}}}}"#);
        let signature = sign_payload("content_negotiation_secret", Timestamp::now().as_second(), &body);
        let request = app
            .post("/api/webhooks/inbound/buwiz-forms")
            .header("x-books-signature", signature);
        let request = match content_type {
            Some(content_type) => request.header("content-type", content_type),
            None => request,
        };
        let response = request.body(body).await;
        response.assert_status(202);
        assert_json_content_type(&response);
    }

    Ok(())
}

#[laravel::test]
async fn multipart_form_control_and_authentication_precedence_are_preserved(app: Application) -> laravel::Result<()> {
    let owner = make_user("multipart-owner@example.com").await;
    let outsider = make_user("multipart-outsider@example.com").await;
    create_workspace(&app, &owner, "multipart-negotiation-co").await;

    let (content_type, body) = multipart_png();
    let multipart = app
        .post("/w/multipart-negotiation-co/reconciliations/smart-upload")
        .acting_as(&owner)
        .header("content-type", content_type)
        .body(body)
        .await;
    assert_ne!(
        multipart.status(),
        415,
        "multipart uploads must reach the upload handler"
    );

    let unauthenticated = app
        .post("/workspaces")
        .header("content-type", "application/json")
        .body(json_body(br#"{"name":"Unauthenticated CT Co"}"#))
        .await;
    unauthenticated.assert_status(401);
    assert_json_content_type(&unauthenticated);

    let outsider_response = app
        .patch("/w/multipart-negotiation-co/settings")
        .acting_as(&outsider)
        .header("content-type", "application/json")
        .body(json_body(br#"{"timezone":"Asia/Singapore"}"#))
        .await;
    outsider_response.assert_status(403);
    assert_json_content_type(&outsider_response);

    let missing_workspace = app
        .patch("/w/no-such-negotiation-workspace/settings")
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(json_body(br#"{"timezone":"Asia/Singapore"}"#))
        .await;
    missing_workspace.assert_status(404);
    assert_json_content_type(&missing_workspace);

    let browser_form_validation = app.post("/workspaces").acting_as(&owner).form([("name", "")]).await;
    assert!(
        browser_form_validation.status() == 302 || browser_form_validation.status() == 303,
        "browser form validation should keep redirects, got {}",
        browser_form_validation.status()
    );

    Ok(())
}
