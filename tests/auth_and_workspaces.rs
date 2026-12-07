use laravel::testing::prelude::*;

use app::mail::{EmailOtpMailable, WorkspaceInvitationMailable};
use laravel::db;
use laravel::mail;

async fn user_count(email: String) -> laravel::Result<i64> {
    let count: Option<i64> = db::query!("SELECT COUNT(*)::BIGINT FROM users WHERE email = {email}")
        .scalar()
        .await?;
    Ok(count.unwrap_or(0))
}

#[laravel::test]
async fn registration_requires_matching_password_confirmation(app: Application) -> laravel::Result<()> {
    for (index, path) in ["/auth/register", "/register"].into_iter().enumerate() {
        let email = format!("confirm-{index}@example.com");

        let mismatched = app
            .post(path)
            .json(json!({
                "name": "Confirmation Mismatch",
                "email": email.clone(),
                "password": "secret-password-123",
                "password_confirmation": "different-password-123"
            }))
            .await;
        mismatched.assert_status(422);
        assert!(mismatched.json()["errors"]["password"].is_array());

        let missing = app
            .post(path)
            .json(json!({
                "name": "Confirmation Missing",
                "email": email.clone(),
                "password": "secret-password-123"
            }))
            .await;
        missing.assert_status(422);
        assert!(missing.json()["errors"]["password"].is_array());
        assert_eq!(user_count(email.clone()).await?, 0);

        let matching = app
            .post(path)
            .json(json!({
                "name": "Confirmation Match",
                "email": email.clone(),
                "password": "secret-password-123",
                "password_confirmation": "secret-password-123"
            }))
            .await;
        matching.assert_status(201);
        assert_eq!(user_count(email).await?, 1);
    }

    Ok(())
}

#[laravel::test]
async fn email_password_register_login_logout_flow(app: Application) -> laravel::Result<()> {
    let reg = app
        .post("/auth/register")
        .json(json!({
            "name": "Alice Bookkeeper",
            "email": "Alice@Example.com",
            "password": "secret-password-123",
            "password_confirmation": "secret-password-123"
        }))
        .await;
    reg.assert_status(201);
    assert_eq!(reg.json()["user"]["email"], "alice@example.com");

    let me = app.get("/auth/me").with_cookies_from(&reg).await;
    me.assert_ok();
    assert_eq!(me.json()["user"]["email"], "alice@example.com");

    let logout = app.post("/auth/logout").with_cookies_from(&reg).await;
    logout.assert_ok();

    let bad_login = app
        .post("/auth/login")
        .json(json!({
            "email": "alice@example.com",
            "password": "wrong-password"
        }))
        .await;
    bad_login.assert_status(422);

    let good_login = app
        .post("/auth/login")
        .json(json!({
            "email": "alice@example.com",
            "password": "secret-password-123"
        }))
        .await;
    good_login.assert_ok();

    app.get("/auth/me").with_cookies_from(&good_login).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn email_otp_flow_is_hashed_single_use_and_expiring(app: Application) -> laravel::Result<()> {
    let fake_mail = mail::fake();

    let req = app
        .post("/auth/otp/request")
        .json(json!({ "email": "otp-user@example.com" }))
        .await;
    req.assert_ok();

    let sent = fake_mail.sent::<EmailOtpMailable>();
    assert_eq!(sent.len(), 1, "Expected exactly one OTP email sent");
    let otp_code = sent[0].mailable().code.clone();
    assert_eq!(otp_code.len(), 6);
    assert!(otp_code.chars().all(|c| c.is_ascii_digit()));

    // Stored hash must not equal plaintext code
    let stored_hash: String =
        db::query!("SELECT code_hash FROM email_otp_codes WHERE email = 'otp-user@example.com' LIMIT 1")
            .scalar()
            .await?
            .expect("otp row exists");
    assert_ne!(stored_hash, otp_code);

    // Wrong code fails
    app.post("/auth/otp/verify")
        .json(json!({ "email": "otp-user@example.com", "code": "000000" }))
        .await
        .assert_status(422);

    // Correct code signs user in
    let verify = app
        .post("/auth/otp/verify")
        .json(json!({
            "email": "otp-user@example.com",
            "code": otp_code,
            "name": "OTP User"
        }))
        .await;
    verify.assert_ok();
    assert_eq!(verify.json()["user"]["email"], "otp-user@example.com");

    // Session cookie from OTP verify authenticates /auth/me
    app.get("/auth/me").with_cookies_from(&verify).await.assert_ok();

    // Single-use: replaying the same code fails
    app.post("/auth/logout").with_cookies_from(&verify).await.assert_ok();
    app.post("/auth/otp/verify")
        .json(json!({ "email": "otp-user@example.com", "code": otp_code }))
        .await
        .assert_status(422);

    // Expired OTP fails
    app.post("/auth/otp/request")
        .json(json!({ "email": "otp-user@example.com" }))
        .await
        .assert_ok();
    let second_code = fake_mail.sent::<EmailOtpMailable>()[1].mailable().code.clone();
    db::query!(
        "UPDATE email_otp_codes
         SET expires_at = now() - INTERVAL '1 minute'
         WHERE email = 'otp-user@example.com' AND consumed_at IS NULL"
    )
    .update()
    .await?;

    app.post("/auth/otp/verify")
        .json(json!({ "email": "otp-user@example.com", "code": second_code }))
        .await
        .assert_status(422);

    Ok(())
}

#[laravel::test]
async fn multi_workspace_creation_url_scoping_and_invitations_flow(app: Application) -> laravel::Result<()> {
    let fake_mail = mail::fake();

    let owner_session = app
        .post("/auth/register")
        .json(json!({
            "name": "Workspace Owner",
            "email": "founder@books.test",
            "password": "password123",
            "password_confirmation": "password123"
        }))
        .await;
    owner_session.assert_status(201);

    // Create PHP workspace (default) and USD workspace
    let ph_res = app
        .post("/workspaces")
        .with_cookies_from(&owner_session)
        .json(json!({
            "name": "Manila HQ",
            "slug": "manila-hq",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ph_res.assert_status(201);
    assert_eq!(ph_res.json()["workspace"]["functional_currency"], "PHP");

    let usd_res = app
        .post("/workspaces")
        .with_cookies_from(&owner_session)
        .json(json!({
            "name": "US Branch",
            "slug": "us-branch",
            "functional_currency": "USD",
            "timezone": "America/New_York"
        }))
        .await;
    usd_res.assert_status(201);
    assert_eq!(usd_res.json()["workspace"]["functional_currency"], "USD");

    // URL-scoped /w/{slug} isolates each workspace without session bleed
    let ph_show = app.get("/w/manila-hq").with_cookies_from(&owner_session).await;
    ph_show.assert_ok();
    assert_eq!(ph_show.json()["workspace"]["slug"], "manila-hq");
    assert!(ph_show.json()["account_count"].as_i64().unwrap_or(0) >= 21);

    let usd_show = app.get("/w/us-branch").with_cookies_from(&owner_session).await;
    usd_show.assert_ok();
    assert_eq!(usd_show.json()["workspace"]["slug"], "us-branch");

    // Invite second user to manila-hq as accountant
    app.post("/w/manila-hq/invitations")
        .with_cookies_from(&owner_session)
        .json(json!({
            "email": "cpa@books.test",
            "role": "accountant"
        }))
        .await
        .assert_status(201);

    let invites = fake_mail.sent::<WorkspaceInvitationMailable>();
    assert_eq!(invites.len(), 1);
    let token = invites[0].mailable().token.clone();

    // Public invitation preview works
    let preview = app.get(format!("/invitations/{token}")).await;
    preview.assert_ok();
    assert_eq!(preview.json()["invitation"]["status"], "pending");

    // Second user registers and accepts invitation
    let invitee_session = app
        .post("/auth/register")
        .json(json!({
            "name": "CPA Accountant",
            "email": "cpa@books.test",
            "password": "password123",
            "password_confirmation": "password123"
        }))
        .await;
    invitee_session.assert_status(201);

    let accept = app
        .post(format!("/invitations/{token}/accept"))
        .with_cookies_from(&invitee_session)
        .await;
    accept.assert_ok();
    assert_eq!(accept.json()["workspace_slug"], "manila-hq");
    assert_eq!(accept.json()["role"], "accountant");

    // Re-accepting the same token returns 410 Gone
    app.post(format!("/invitations/{token}/accept"))
        .with_cookies_from(&invitee_session)
        .await
        .assert_status(410);

    // Invitee can access manila-hq, but is forbidden from us-branch
    app.get("/w/manila-hq")
        .with_cookies_from(&invitee_session)
        .await
        .assert_ok();
    app.get("/w/us-branch")
        .with_cookies_from(&invitee_session)
        .await
        .assert_status(403);

    Ok(())
}

#[laravel::test]
async fn guest_only_pages_redirect_signed_in_users_to_their_workspace(app: Application) -> laravel::Result<()> {
    app.get("/login")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await
        .assert_ok();
    app.get("/register")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await
        .assert_ok();

    let session = app
        .post("/auth/register")
        .json(json!({
            "name": "Signed In",
            "email": "signed-in@books.test",
            "password": "password123",
            "password_confirmation": "password123"
        }))
        .await;
    session.assert_status(201);

    app.get("/home")
        .with_cookies_from(&session)
        .await
        .assert_redirect_to("/workspaces/create");

    app.post("/workspaces")
        .with_cookies_from(&session)
        .json(json!({ "name": "Signed In Co", "slug": "signed-in-co" }))
        .await
        .assert_status(201);

    for path in ["/login", "/register"] {
        app.get(path)
            .with_cookies_from(&session)
            .await
            .assert_redirect_to("/home");
    }
    app.post("/login/otp")
        .with_cookies_from(&session)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .json(json!({ "email": "signed-in@books.test" }))
        .await
        .assert_redirect_to("/home");

    app.get("/home")
        .with_cookies_from(&session)
        .await
        .assert_redirect_to("/w/signed-in-co");
    app.get("/login")
        .with_cookies_from(&session)
        .follow_redirects()
        .await
        .assert_ok();

    app.get("/login")
        .with_cookies_from(&session)
        .with_ip([127, 0, 0, 1])
        .header("x-forwarded-proto", "https")
        .await
        .assert_header_contains("location", "https://");

    Ok(())
}
