use app::accounting::{date_in_timezone, is_valid_timezone, mtd_range_in_timezone};
use app::models::{User, WorkspaceRole};
use app::tenancy::with_admin_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use laravel::time::{Timestamp, civil::Date};
use serde_json::{Value, json};

async fn make_user(name: &str, email: &str) -> laravel::Result<User> {
    let pw = Password::from("Phase4Pass!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
}

async fn add_member(ws_id: Uuid, user: &User, role: WorkspaceRole) -> laravel::Result<()> {
    let member_id = str::uuid();
    let uid = user.id as i64;
    let role_str = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {uid}, {role_str})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

#[laravel::test]
async fn workspace_timezone_mtd_boundary_and_settings_rbac(app: Application) -> laravel::Result<()> {
    // 1. Verify UTC+8 month boundary: 2026-02-28T17:30:00Z is already 2026-03-01 01:30 in Asia/Manila
    let boundary_ts: Timestamp = "2026-02-28T17:30:00Z".parse().expect("valid timestamp");
    assert_eq!(date_in_timezone(boundary_ts, "UTC"), Date::new(2026, 2, 28).unwrap());
    assert_eq!(
        mtd_range_in_timezone(boundary_ts, "UTC"),
        (Date::new(2026, 2, 1).unwrap(), Date::new(2026, 2, 28).unwrap())
    );
    assert_eq!(
        date_in_timezone(boundary_ts, "Asia/Manila"),
        Date::new(2026, 3, 1).unwrap()
    );
    assert_eq!(
        mtd_range_in_timezone(boundary_ts, "Asia/Manila"),
        (Date::new(2026, 3, 1).unwrap(), Date::new(2026, 3, 1).unwrap())
    );

    // Year-end UTC+8 boundary: 2025-12-31T18:00:00Z is 2026-01-01 02:00 in Asia/Manila
    let nye_ts: Timestamp = "2025-12-31T18:00:00Z".parse().expect("valid timestamp");
    assert_eq!(
        mtd_range_in_timezone(nye_ts, "Asia/Manila"),
        (Date::new(2026, 1, 1).unwrap(), Date::new(2026, 1, 1).unwrap())
    );
    assert!(is_valid_timezone("Asia/Manila"));
    assert!(is_valid_timezone("America/New_York"));
    assert!(!is_valid_timezone("Mars/Olympus_Mons"));

    // 2. Verify PATCH /w/{slug}/settings RBAC (owner + admin allowed; accountant/bookkeeper/viewer 403)
    let owner = make_user("Owner TZ", "owner-tz@example.com").await?;
    let admin = make_user("Admin TZ", "admin-tz@example.com").await?;
    let accountant = make_user("Accountant TZ", "acct-tz@example.com").await?;
    let bookkeeper = make_user("Bookkeeper TZ", "bk-tz@example.com").await?;
    let viewer = make_user("Viewer TZ", "viewer-tz@example.com").await?;

    let ws_resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": "Manila Books",
            "slug": "manila-books",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ws_resp.assert_status(201);
    let ws_id: Uuid = ws_resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();

    add_member(ws_id, &admin, WorkspaceRole::Admin).await?;
    add_member(ws_id, &accountant, WorkspaceRole::Accountant).await?;
    add_member(ws_id, &bookkeeper, WorkspaceRole::Bookkeeper).await?;
    add_member(ws_id, &viewer, WorkspaceRole::Viewer).await?;

    // Owner updates name & timezone
    let owner_patch = app
        .patch("/w/manila-books/settings")
        .acting_as(&owner)
        .json(json!({
            "name": "Manila Books Updated",
            "timezone": "Asia/Singapore"
        }))
        .await;
    owner_patch.assert_status(200);
    assert_eq!(owner_patch.json()["workspace"]["name"], "Manila Books Updated");
    assert_eq!(owner_patch.json()["workspace"]["timezone"], "Asia/Singapore");

    // Admin updates timezone back to Asia/Manila
    let admin_patch = app
        .patch("/w/manila-books/settings")
        .acting_as(&admin)
        .json(json!({ "timezone": "Asia/Manila" }))
        .await;
    admin_patch.assert_status(200);
    assert_eq!(admin_patch.json()["workspace"]["timezone"], "Asia/Manila");

    // Invalid timezone rejected with 422
    let bad_tz = app
        .patch("/w/manila-books/settings")
        .acting_as(&owner)
        .json(json!({ "timezone": "Invalid/Timezone" }))
        .await;
    bad_tz.assert_status(422);

    // Accountant, bookkeeper, and viewer get 403
    for user in [&accountant, &bookkeeper, &viewer] {
        let denied = app
            .patch("/w/manila-books/settings")
            .acting_as(user)
            .json(json!({ "name": "Unauthorized Rename" }))
            .await;
        denied.assert_status(403);
    }

    Ok(())
}

#[laravel::test]
async fn batch_transactions_enforce_period_lock_and_balance_atomically(app: Application) -> laravel::Result<()> {
    let owner = make_user("Batch Owner", "batch-owner@example.com").await?;
    let ws_resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": "Batch Co",
            "slug": "batch-co",
            "functional_currency": "PHP"
        }))
        .await;
    ws_resp.assert_status(201);

    let accts_resp = app.get("/w/batch-co/accounts").acting_as(&owner).await;
    accts_resp.assert_status(200);
    let accounts = accts_resp.json()["accounts"].as_array().unwrap().clone();
    let cash_id = accounts.iter().find(|a| a["account_number"] == "10100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rev_id = accounts.iter().find(|a| a["account_number"] == "40100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Close period through 2026-01-31
    let close_resp = app
        .post("/w/batch-co/periods/close")
        .acting_as(&owner)
        .json(json!({ "closed_through": "2026-01-31", "notes": "Jan close" }))
        .await;
    close_resp.assert_status(200);

    // 1. Batch where entry 1 is open and entry 2 is in closed period -> 422 + atomic rollback (0 created)
    let closed_batch = app
        .post("/w/batch-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({
            "entries": [
                {
                    "entry_date": "2026-02-10",
                    "transaction_type": "journal",
                    "description": "Open entry",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "500.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "500.00" }
                    ]
                },
                {
                    "entry_date": "2026-01-20",
                    "transaction_type": "journal",
                    "description": "Closed period entry",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "100.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "100.00" }
                    ]
                }
            ]
        }))
        .await;
    closed_batch.assert_status(422);

    let list_after_closed = app.get("/w/batch-co/transactions").acting_as(&owner).await;
    list_after_closed.assert_status(200);
    assert_eq!(list_after_closed.json()["transactions"].as_array().unwrap().len(), 0);

    // 2. Batch where entry 2 is unbalanced -> 422 + atomic rollback (0 created)
    let unbalanced_batch = app
        .post("/w/batch-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({
            "entries": [
                {
                    "entry_date": "2026-02-10",
                    "transaction_type": "journal",
                    "description": "Balanced first entry",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "500.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "500.00" }
                    ]
                },
                {
                    "entry_date": "2026-02-11",
                    "transaction_type": "journal",
                    "description": "Unbalanced second entry",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "300.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "200.00" }
                    ]
                }
            ]
        }))
        .await;
    unbalanced_batch.assert_status(422);

    let list_after_unbalanced = app.get("/w/batch-co/transactions").acting_as(&owner).await;
    assert_eq!(
        list_after_unbalanced.json()["transactions"].as_array().unwrap().len(),
        0
    );

    // 3. Valid open-period balanced batch -> 201 + both posted
    let ok_batch = app
        .post("/w/batch-co/transactions/batch")
        .acting_as(&owner)
        .json(json!({
            "entries": [
                {
                    "entry_date": "2026-02-10",
                    "transaction_type": "journal",
                    "description": "Batch entry 1",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "500.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "500.00" }
                    ]
                },
                {
                    "entry_date": "2026-02-12",
                    "transaction_type": "journal",
                    "description": "Batch entry 2",
                    "post": true,
                    "lines": [
                        { "account_id": cash_id, "debit": "250.00", "credit": "0" },
                        { "account_id": rev_id, "debit": "0", "credit": "250.00" }
                    ]
                }
            ]
        }))
        .await;
    ok_batch.assert_status(201);
    assert_eq!(ok_batch.json()["transactions"].as_array().unwrap().len(), 2);

    Ok(())
}

#[laravel::test]
async fn end_to_end_inertia_smoke_register_workspace_post_and_reports(app: Application) -> laravel::Result<()> {
    // 1. Guest Inertia pages: /login and /register
    let login_page = app
        .get("/login")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    login_page.assert_status(200);
    assert_eq!(login_page.json()["component"], "Auth/Login");

    let register_page = app
        .get("/register")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    register_page.assert_status(200);
    assert_eq!(register_page.json()["component"], "Auth/Register");

    // 2. Register through POST /register (alias matching Auth/Register.tsx)
    let reg_resp = app
        .post("/register")
        .json(json!({
            "name": "Smoke Accountant",
            "email": "smoke@example.com",
            "password": "SmokePassword!2026",
            "password_confirmation": "SmokePassword!2026"
        }))
        .await;
    reg_resp.assert_status(201);

    let user = db::query!(
        "SELECT id, name, email, email_verified_at, password, remember_token, created_at, updated_at
         FROM users WHERE email = 'smoke@example.com'"
    )
    .select_one_as::<User>()
    .await?
    .expect("registered user exists");

    // 3. Workspaces/Create Inertia page
    let ws_create_page = app
        .get("/workspaces/create")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    ws_create_page.assert_status(200);
    let ws_create_json = ws_create_page.json();
    assert_eq!(ws_create_json["component"], "Workspaces/Create");
    assert_eq!(ws_create_json["props"]["defaultCurrency"], "PHP");
    assert_eq!(ws_create_json["props"]["defaultTimezone"], "Asia/Manila");

    // 4. Create workspace via POST /workspaces
    let ws_resp = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": "Smoke Accounting Co",
            "slug": "smoke-co",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ws_resp.assert_status(201);

    // 5. Settings Inertia page
    let settings_page = app
        .get("/w/smoke-co/settings?tab=members")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    settings_page.assert_status(200);
    let settings_json = settings_page.json();
    assert_eq!(settings_json["component"], "Workspaces/Settings");
    assert_eq!(settings_json["props"]["initialTab"], "members");
    assert_eq!(settings_json["props"]["workspace"]["slug"], "smoke-co");
    assert!(settings_json["props"]["members"].is_array());
    assert!(settings_json["props"]["categoryMappings"].is_array());
    assert!(settings_json["props"]["accounts"].is_array());
    assert!(settings_json["props"]["webhooks"].is_array());

    // 6. Accounts/Index Inertia page
    let accounts_page = app
        .get("/w/smoke-co/accounts")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    accounts_page.assert_status(200);
    let accounts_json = accounts_page.json();
    assert_eq!(accounts_json["component"], "Accounts/Index");
    let accounts = accounts_json["props"]["accounts"].as_array().unwrap().clone();
    assert!(!accounts.is_empty());
    assert!(accounts_json["props"]["presetCatalog"]["presets"].is_array());

    let cash_id = accounts.iter().find(|a| a["account_number"] == "10100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rev_id = accounts.iter().find(|a| a["account_number"] == "40100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 7. Transactions/Create Inertia page (both /transactions/create and /transactions/new)
    for path in [
        "/w/smoke-co/transactions/create?tab=pay_in",
        "/w/smoke-co/transactions/new",
    ] {
        let create_tx_page = app
            .get(path)
            .acting_as(&user)
            .header("X-Inertia", "true")
            .header("X-Requested-With", "XMLHttpRequest")
            .await;
        create_tx_page.assert_status(200);
        assert_eq!(create_tx_page.json()["component"], "Transactions/Create");
        assert!(create_tx_page.json()["props"]["accounts"].is_array());
        assert!(create_tx_page.json()["props"]["taxCodes"].is_array());
    }

    // 8. Post a balanced transaction via POST /w/smoke-co/transactions
    let post_tx = app
        .post("/w/smoke-co/transactions")
        .acting_as(&user)
        .json(json!({
            "entry_date": "2026-03-15",
            "transaction_type": "journal",
            "description": "Smoke test consulting revenue",
            "post": true,
            "lines": [
                { "account_id": cash_id, "debit": "15000.00", "credit": "0" },
                { "account_id": rev_id, "debit": "0", "credit": "15000.00" }
            ]
        }))
        .await;
    post_tx.assert_status(201);
    let tx_id = post_tx.json()["transaction"]["header"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 9. Transactions/Index and Transactions/Show Inertia pages
    let tx_index_page = app
        .get("/w/smoke-co/transactions")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    tx_index_page.assert_status(200);
    let tx_index_json = tx_index_page.json();
    assert_eq!(tx_index_json["component"], "Transactions/Index");
    assert_eq!(tx_index_json["props"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(tx_index_json["props"]["entries"][0]["total_debit"], "15000.00000000");

    let tx_show_page = app
        .get(format!("/w/smoke-co/transactions/{tx_id}"))
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    tx_show_page.assert_status(200);
    let tx_show_json = tx_show_page.json();
    assert_eq!(tx_show_json["component"], "Transactions/Show");
    assert_eq!(tx_show_json["props"]["entry"]["id"], tx_id);
    assert_eq!(tx_show_json["props"]["entry"]["lines"].as_array().unwrap().len(), 2);

    // 10. Dashboard, Financials, Tax/Summary, and Reference/Index Inertia pages
    let dash_page = app
        .get("/w/smoke-co")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    dash_page.assert_status(200);
    assert_eq!(dash_page.json()["component"], "Dashboard/Index");
    assert_eq!(dash_page.json()["props"]["workspace"]["slug"], "smoke-co");

    let fin_page = app
        .get("/w/smoke-co/financials?from=2026-03-01&to=2026-03-31&tab=trial-balance")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    fin_page.assert_status(200);
    let fin_json = fin_page.json();
    assert_eq!(fin_json["component"], "Financials/Index");
    assert_eq!(fin_json["props"]["trialBalance"]["total_debit"], "15000.00000000");
    assert_eq!(fin_json["props"]["trialBalance"]["total_credit"], "15000.00000000");
    assert_eq!(fin_json["props"]["balanceSheet"]["total_assets"], "15000.00000000");
    assert_eq!(
        fin_json["props"]["balanceSheet"]["total_liabilities_and_equity"],
        "15000.00000000"
    );
    assert_eq!(fin_json["props"]["profitLoss"]["net_income"], "15000.00000000");

    let tax_page = app
        .get("/w/smoke-co/reports/tax-summary?from=2026-03-01&to=2026-03-31")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    tax_page.assert_status(200);
    assert_eq!(tax_page.json()["component"], "Tax/Summary");

    let ref_page = app
        .get("/w/smoke-co/reference")
        .acting_as(&user)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    ref_page.assert_status(200);
    assert_eq!(ref_page.json()["component"], "Reference/Index");

    // 11. Invitations/Show Inertia vs JSON negotiation
    let inv_inertia = app
        .get("/invitations/nonexistent-token")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    inv_inertia.assert_status(200);
    assert_eq!(inv_inertia.json()["component"], "Invitations/Show");
    assert_eq!(inv_inertia.json()["props"]["invitation"], Value::Null);
    assert!(inv_inertia.json()["props"]["error"].is_string());

    let inv_json = app.get("/invitations/nonexistent-token").await;
    inv_json.assert_status(404);

    // Verify HandleInertiaRequests shares auth and workspaces
    assert_eq!(inv_inertia.json()["props"]["auth"]["user"], Value::Null);
    assert_eq!(
        settings_page.json()["props"]["auth"]["user"]["email"],
        "smoke@example.com"
    );
    assert_eq!(
        settings_page.json()["props"]["workspaces"].as_array().map(Vec::len),
        Some(1)
    );

    Ok(())
}

#[laravel::test]
async fn api_token_scopes_are_canonical_and_plaintext_is_create_only(app: Application) -> laravel::Result<()> {
    let owner = make_user("Token Owner", "token-owner@example.com").await?;
    let ws_resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": "Token Scope Books",
            "slug": "token-scope-books",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ws_resp.assert_status(201);

    for payload in [
        json!({ "name": "missing-scopes" }),
        json!({ "name": "empty-scopes", "scopes": [] }),
        json!({ "name": "explicit-tax-read", "scopes": ["tax:read"] }),
    ] {
        let created = app
            .post("/w/token-scope-books/api-tokens")
            .acting_as(&owner)
            .json(payload)
            .await;
        created.assert_status(201);
        let body = created.json();
        assert_eq!(body["token"]["scopes"], json!(["tax:read"]));
        assert!(
            body["plaintext_token"]
                .as_str()
                .is_some_and(|token| token.starts_with("bks"))
        );
        assert!(body["token"].get("plaintext_token").is_none());
        assert!(body["token"].get("token_hash").is_none());
    }

    for (name, scopes, expected) in [
        ("unknown-scope", json!(["tax:write"]), "tax:write"),
        ("wildcard-scope", json!(["*"]), "*"),
        ("mixed-invalid-scope", json!(["tax:read", "ledger:read"]), "ledger:read"),
    ] {
        let rejected = app
            .post("/w/token-scope-books/api-tokens")
            .acting_as(&owner)
            .json(json!({ "name": name, "scopes": scopes }))
            .await;
        rejected.assert_status(422);
        let body = rejected.json();
        assert!(body["errors"]["scopes"].is_array());
        assert!(body["message"].as_str().unwrap().contains(expected));
    }

    let list = app.get("/w/token-scope-books/api-tokens").acting_as(&owner).await;
    list.assert_status(200);
    let tokens = list.json()["api_tokens"].as_array().unwrap().clone();
    assert_eq!(tokens.len(), 3);
    assert!(tokens.iter().all(|token| token["scopes"] == json!(["tax:read"])));
    assert!(tokens.iter().all(|token| token.get("plaintext_token").is_none()));
    assert!(tokens.iter().all(|token| token.get("token_hash").is_none()));

    Ok(())
}

#[laravel::test]
async fn settings_m7_inertia_redirect_tokens_rbac_and_currency_guard(app: Application) -> laravel::Result<()> {
    let q = queue::fake();
    let owner = make_user("M7 Owner", "m7-owner@example.com").await?;
    let viewer = make_user("M7 Viewer", "m7-viewer@example.com").await?;

    let ws_resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": "M7 Books",
            "slug": "m7-books",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ws_resp.assert_status(201);
    let ws_id: Uuid = ws_resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    add_member(ws_id, &viewer, WorkspaceRole::Viewer).await?;

    // Create a webhook and an API token as owner
    let wh_resp = app
        .post("/w/m7-books/webhooks")
        .acting_as(&owner)
        .json(json!({
            "url": "https://hooks.example.com/books",
            "description": "Accounting hook",
            "events": ["journal.posted"]
        }))
        .await;
    wh_resp.assert_status(201);

    let tok_resp = app
        .post("/w/m7-books/api-tokens")
        .acting_as(&owner)
        .json(json!({ "name": "buwiz-forms", "scopes": ["tax:read"] }))
        .await;
    tok_resp.assert_status(201);

    // Owner sees tab=tokens and apiTokens metadata (no plaintext/hash)
    let owner_settings = app
        .get("/w/m7-books/settings?tab=tokens")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    owner_settings.assert_status(200);
    let os_json = owner_settings.json();
    assert_eq!(os_json["props"]["initialTab"], "tokens");
    let tokens = os_json["props"]["apiTokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["name"], "buwiz-forms");
    assert!(tokens[0]["token_last4"].is_string());
    assert!(tokens[0].get("plaintext_token").is_none());
    assert!(tokens[0].get("token_hash").is_none());
    assert_eq!(os_json["props"]["webhooks"].as_array().unwrap().len(), 1);

    // Viewer gets empty webhooks, invitations, and apiTokens
    let viewer_settings = app
        .get("/w/m7-books/settings?tab=tokens")
        .acting_as(&viewer)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    viewer_settings.assert_status(200);
    let vs_json = viewer_settings.json();
    assert_eq!(vs_json["props"]["initialTab"], "general");
    assert!(vs_json["props"]["apiTokens"].as_array().unwrap().is_empty());
    assert!(vs_json["props"]["webhooks"].as_array().unwrap().is_empty());
    assert!(vs_json["props"]["invitations"].as_array().unwrap().is_empty());

    // PATCH /settings validates fiscal_year_start_month (1..=12)
    let bad_fy = app
        .patch("/w/m7-books/settings")
        .acting_as(&owner)
        .json(json!({ "fiscal_year_start_month": 13 }))
        .await;
    bad_fy.assert_status(422);

    // PATCH /settings with X-Inertia returns 303 See Other -> /w/m7-books/settings
    // and persists fiscal_year_start_month + currency change before any journals exist
    let inertia_patch = app
        .patch("/w/m7-books/settings")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .json(json!({
            "name": "M7 Books Renamed",
            "timezone": "Asia/Manila",
            "fiscal_year_start_month": 4,
            "functional_currency": "USD"
        }))
        .await;
    inertia_patch.assert_status(303);
    assert_eq!(
        inertia_patch.header("location").unwrap_or_default(),
        "/w/m7-books/settings"
    );

    // Partial update preserves fiscal_year_start_month and timezone
    let partial_patch = app
        .patch("/w/m7-books/settings")
        .acting_as(&owner)
        .json(json!({ "name": "M7 Books Final" }))
        .await;
    partial_patch.assert_status(200);
    assert_eq!(partial_patch.json()["workspace"]["fiscal_year_start_month"], 4);
    assert_eq!(partial_patch.json()["workspace"]["functional_currency"], "USD");

    // Once a journal exists, changing functional_currency returns 422, while sending unchanged USD succeeds
    let accounts_resp = app.get("/w/m7-books/accounts").acting_as(&owner).await;
    let accounts = accounts_resp.json()["accounts"].as_array().unwrap().clone();
    let cash_id = accounts.iter().find(|a| a["account_number"] == "10100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rev_id = accounts.iter().find(|a| a["account_type"] == "revenue").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let tx_resp = app
        .post("/w/m7-books/transactions")
        .acting_as(&owner)
        .json(json!({
            "entry_date": "2026-03-10",
            "transaction_type": "journal",
            "description": "First USD entry",
            "post": true,
            "lines": [
                { "account_id": cash_id, "debit": "100.00", "credit": "0" },
                { "account_id": rev_id, "debit": "0", "credit": "100.00" }
            ]
        }))
        .await;
    tx_resp.assert_status(201);
    q.assert_pushed_times::<app::jobs::DeliverWebhookJob>(1);

    let locked_ccy = app
        .patch("/w/m7-books/settings")
        .acting_as(&owner)
        .json(json!({ "functional_currency": "PHP" }))
        .await;
    locked_ccy.assert_status(422);

    let same_ccy = app
        .patch("/w/m7-books/settings")
        .acting_as(&owner)
        .json(json!({
            "name": "M7 Books Final",
            "timezone": "Asia/Manila",
            "fiscal_year_start_month": 4,
            "functional_currency": "USD"
        }))
        .await;
    same_ccy.assert_status(200);

    Ok(())
}

#[laravel::test]
async fn foreign_currency_inertia_roundtrip_otp_and_realtime_revocation(app: Application) -> laravel::Result<()> {
    let owner = make_user("FX Owner", "fx-owner@example.com").await?;
    let teammate = make_user("FX Teammate", "fx-teammate@example.com").await?;

    // 1. Inertia OTP request re-renders Auth/Login with otpSent=true
    let _mail_fake = laravel::mail::fake();
    let otp_inertia = app
        .post("/login/otp")
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .json(json!({ "email": "fx-owner@example.com" }))
        .await;
    otp_inertia.assert_status(200);
    assert_eq!(otp_inertia.json()["component"], "Auth/Login");
    assert_eq!(otp_inertia.json()["props"]["otpSent"], true);
    assert_eq!(otp_inertia.json()["props"]["initialTab"], "otp");

    // 2. Foreign-currency browser submission does not double-convert and Inertia totals match foreign currency
    let ws_resp = app
        .post("/workspaces")
        .acting_as(&owner)
        .json(json!({
            "name": "FX Co",
            "slug": "fx-co",
            "functional_currency": "PHP",
            "timezone": "Asia/Manila"
        }))
        .await;
    ws_resp.assert_status(201);
    let ws_id: Uuid = ws_resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();

    let accounts_resp = app.get("/w/fx-co/accounts").acting_as(&owner).await;
    let accounts = accounts_resp.json()["accounts"].as_array().unwrap().clone();
    let cash_id = accounts.iter().find(|a| a["account_number"] == "10100").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rev_id = accounts.iter().find(|a| a["account_type"] == "revenue").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Browser sends pre-converted PHP base in debit/credit (5600) AND original USD in foreign_debit/foreign_credit (100)
    let fx_tx = app
        .post("/w/fx-co/transactions")
        .acting_as(&owner)
        .json(json!({
            "entry_date": "2026-03-15",
            "transaction_type": "journal",
            "description": "USD consulting invoice",
            "currency_code": "USD",
            "exchange_rate": "56",
            "post": true,
            "lines": [
                {
                    "account_id": cash_id,
                    "debit": "5600.00",
                    "credit": "0.00",
                    "foreign_debit": "100.00",
                    "foreign_credit": "0.00"
                },
                {
                    "account_id": rev_id,
                    "debit": "0.00",
                    "credit": "5600.00",
                    "foreign_debit": "0.00",
                    "foreign_credit": "100.00"
                }
            ]
        }))
        .await;
    fx_tx.assert_status(201);
    let saved_lines = fx_tx.json()["transaction"]["lines"].as_array().unwrap().clone();
    assert_eq!(saved_lines[0]["foreign_debit"], "100.00000000");
    assert_eq!(saved_lines[0]["debit"], "5600.00000000");

    // Inertia Transactions/Index shows 100.00000000 USD alongside 5600.00000000 PHP functional total
    let idx_page = app
        .get("/w/fx-co/transactions")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    idx_page.assert_status(200);
    assert_eq!(idx_page.json()["props"]["entries"][0]["currency_code"], "USD");
    assert_eq!(idx_page.json()["props"]["entries"][0]["total_debit"], "100.00000000");
    assert_eq!(
        idx_page.json()["props"]["entries"][0]["functional_total_debit"],
        "5600.00000000"
    );
    assert_eq!(
        idx_page.json()["props"]["entries"][0]["functional_total_credit"],
        "5600.00000000"
    );

    // Dashboard Recent Transactions returns functional-currency amount (PHP) and foreign_amount (USD) separately
    let dash_page = app
        .get("/w/fx-co")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    dash_page.assert_status(200);
    let recent = &dash_page.json()["props"]["summary"]["recent_transactions"][0];
    assert_eq!(recent["amount"], "5600.00000000");
    assert_eq!(recent["foreign_amount"], "100.00000000");
    assert_eq!(recent["currency_code"], "USD");

    // 3. Realtime channel access is checked live and revoked immediately on member removal
    add_member(ws_id, &teammate, WorkspaceRole::Accountant).await?;
    assert!(app::routes::channels::can_subscribe_workspace(teammate.id as i64, ws_id).await?);

    let members_resp = app.get("/w/fx-co/members").acting_as(&owner).await;
    let member_id = members_resp.json()["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["email"] == "fx-teammate@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Role change keeps live workspace membership while broadcasting member.updated
    let _bcast = laravel::broadcast::fake();
    let role_resp = app
        .patch(format!("/w/fx-co/members/{member_id}"))
        .acting_as(&owner)
        .json(json!({ "role": "viewer" }))
        .await;
    role_resp.assert_status(200);
    assert!(app::routes::channels::can_subscribe_workspace(teammate.id as i64, ws_id).await?);

    // Removing the member immediately revokes private-workspaces.{ws_id} channel authorization
    let del_resp = app
        .delete(format!("/w/fx-co/members/{member_id}"))
        .acting_as(&owner)
        .await;
    del_resp.assert_status(200);
    assert!(!app::routes::channels::can_subscribe_workspace(teammate.id as i64, ws_id).await?);

    Ok(())
}
