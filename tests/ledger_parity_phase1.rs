use app::accounting::{CreateJournalInput, JournalLineInput, JournalService, TransactionKind};
use app::models::{User, WorkspaceRole};
use app::seeders::seed_demo_workspaces;
use app::tenancy::{with_admin_context, with_workspace_context};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use laravel::time::civil::Date;
use serde_json::{Value, json};

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn dt(s: &str) -> Date {
    s.parse::<Date>().expect("valid ISO date")
}

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("LedgerTest!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
    .expect("create user")
}

async fn add_member(workspace_id: Uuid, user_id: i64, role: WorkspaceRole) {
    let id = str::uuid();
    let role_str = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({id}, {workspace_id}, {user_id}, {role_str})"
        )
        .insert()
        .await
    })
    .await
    .expect("add member");
}

async fn create_workspace(app: &Application, owner: &User, name: &str, slug: &str) -> Uuid {
    let resp = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": name,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    resp.assert_status(201);
    resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

async fn find_account_id(ws_id: Uuid, user_id: i64, account_number: &str) -> Uuid {
    let acct_num = account_number.to_string();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let id: Uuid =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = {acct_num} LIMIT 1")
                .scalar::<Uuid>()
                .await?
                .expect("account exists");
        Ok(id)
    })
    .await
    .expect("find account")
}

#[laravel::test]
async fn test_ledger_phase1_grouped_flat_running_balance_and_dimensions(app: Application) {
    let owner = create_user("ledger-owner@example.com", "Alex Santos").await;
    let viewer = create_user("ledger-viewer@example.com", "Bea Viewer").await;
    let ws_id = create_workspace(&app, &owner, "Ledger Test Co", "ledger-test-co").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    let cash_id = find_account_id(ws_id, owner.id as i64, "10100").await;
    let rev_id = find_account_id(ws_id, owner.id as i64, "40100").await;
    let exp_id = find_account_id(ws_id, owner.id as i64, "60400").await;

    let owner_id = owner.id as i64;
    let (party_id, dept_id, loc_id) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let party_id = str::uuid();
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type, is_active)
                 VALUES ({party_id}, {ws_id}, 'Acme Corp', 'customer', TRUE)"
            )
            .insert()
            .await?;

            let dept_id = str::uuid();
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name, is_active)
                 VALUES ({dept_id}, {ws_id}, 'department', 'OPS', 'Operations', TRUE)"
            )
            .insert()
            .await?;

            let loc_id = str::uuid();
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name, is_active)
                 VALUES ({loc_id}, {ws_id}, 'location', 'MNL', 'Makati HQ', TRUE)"
            )
            .insert()
            .await?;

            // 1. Opening entry in Oct 2026 (+1000.00 Cash / Revenue)
            JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-10-15"),
                    transaction_type: TransactionKind::PayIn,
                    description: "Opening sale".to_string(),
                    reference: Some("INV-100".to_string()),
                    currency_code: "PHP".to_string(),
                    exchange_rate: None,
                    party_id: Some(party_id),
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: cash_id,
                            description: Some("Cash in".to_string()),
                            debit: d("1000.00"),
                            credit: d("0.00"),
                            party_id: Some(party_id),
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: rev_id,
                            description: Some("Sales".to_string()),
                            debit: d("0.00"),
                            credit: d("1000.00"),
                            party_id: Some(party_id),
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;

            // 2. Nov 5 entry (+250.50) with department + independent location_dimension_id
            let j2 = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-05"),
                    transaction_type: TransactionKind::PayIn,
                    description: "November retainer".to_string(),
                    reference: Some("INV-201".to_string()),
                    currency_code: "PHP".to_string(),
                    exchange_rate: None,
                    party_id: Some(party_id),
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: cash_id,
                            description: Some("Retainer cash".to_string()),
                            debit: d("250.50"),
                            credit: d("0.00"),
                            party_id: Some(party_id),
                            tax_code_id: None,
                            dimension_id: Some(dept_id),
                        },
                        JournalLineInput {
                            account_id: rev_id,
                            description: Some("Retainer revenue".to_string()),
                            debit: d("0.00"),
                            credit: d("250.50"),
                            party_id: Some(party_id),
                            tax_code_id: None,
                            dimension_id: Some(dept_id),
                        },
                    ],
                },
                false,
            )
            .await?;
            let j2_id = j2.header.id;
            db::query!(
                "UPDATE journal_lines SET location_dimension_id = {loc_id}
                 WHERE workspace_id = {ws_id} AND journal_header_id = {j2_id}"
            )
            .update()
            .await?;
            JournalService::post_draft(ws_id, owner_id, j2_id).await?;

            // 3. Nov 10 expense (-100.25) marked source = 'import'
            let j3 = JournalService::create_journal(
                ws_id,
                "PHP",
                owner_id,
                CreateJournalInput {
                    entry_date: dt("2026-11-10"),
                    transaction_type: TransactionKind::PayOut,
                    description: "Fiber internet bill".to_string(),
                    reference: Some("BILL-99".to_string()),
                    currency_code: "PHP".to_string(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: exp_id,
                            description: Some("ISP charge".to_string()),
                            debit: d("100.25"),
                            credit: d("0.00"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: cash_id,
                            description: Some("Cash out".to_string()),
                            debit: d("0.00"),
                            credit: d("100.25"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                false,
            )
            .await?;
            let j3_id = j3.header.id;
            db::query!(
                "UPDATE journal_headers SET source = 'import'
                 WHERE workspace_id = {ws_id} AND id = {j3_id}"
            )
            .update()
            .await?;
            JournalService::post_draft(ws_id, owner_id, j3_id).await?;

            Ok((party_id, dept_id, loc_id))
        })
        .await
        .expect("seed journals");

    // 1. All-accounts grouped view for Nov 2026
    let resp = app
        .get("/w/ledger-test-co/transactions?date_from=2026-11-01&date_to=2026-11-30")
        .acting_as(&owner)
        .await;
    resp.assert_status(200);
    let body: Value = resp.json();
    assert_eq!(body["can_draft"], true);
    assert_eq!(body["can_post"], true);
    assert_eq!(body["date_range"]["from"], "2026-11-01");
    assert_eq!(body["date_range"]["to"], "2026-11-30");
    assert_eq!(body["departments"].as_array().unwrap().len(), 1);
    assert_eq!(body["locations"].as_array().unwrap().len(), 1);
    assert_eq!(body["account_balances"][cash_id.to_string()]["balance"], "1150.25");
    assert_eq!(body["account_balances"][cash_id.to_string()]["count"], 2);
    assert_eq!(body["account_balances"][rev_id.to_string()]["balance"], "1250.50");
    assert!(body["opening_balance"].is_null());
    let groups = body["groups"].as_array().unwrap();
    assert!(groups.len() >= 3);

    // Viewer RBAC booleans
    let v_resp = app
        .get("/w/ledger-test-co/transactions?date_from=2026-11-01&date_to=2026-11-30")
        .acting_as(&viewer)
        .await;
    v_resp.assert_status(200);
    let v_body: Value = v_resp.json();
    assert_eq!(v_body["can_draft"], false);
    assert_eq!(v_body["can_post"], false);
    assert_eq!(v_body["can_void"], false);
    assert_eq!(v_body["can_close_period"], false);

    // 2. Single-account flat view with opening_balance + exact running_balance (DESC display order)
    let flat_resp = app
        .get(format!(
            "/w/ledger-test-co/transactions?account_id={cash_id}&date_from=2026-11-01&date_to=2026-11-30"
        ))
        .acting_as(&owner)
        .await;
    flat_resp.assert_status(200);
    let flat: Value = flat_resp.json();
    assert_eq!(flat["opening_balance"], "1000.00");
    // Sidebar badge counts for OTHER accounts remain intact when a single account is selected
    assert_eq!(flat["account_balances"][rev_id.to_string()]["count"], 1);
    assert_eq!(flat["account_balances"][exp_id.to_string()]["count"], 1);
    let rows = flat["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first: Nov 10 (-100.25 -> 1150.25), then Nov 5 (+250.50 -> 1250.50)
    assert_eq!(rows[0]["entry_date"], "2026-11-10");
    assert_eq!(rows[0]["source"], "import");
    assert_eq!(rows[0]["credit"], "100.25");
    assert_eq!(rows[0]["running_balance"], "1150.25");
    assert_eq!(rows[0]["created_by_initials"], "AS");

    assert_eq!(rows[1]["entry_date"], "2026-11-05");
    assert_eq!(rows[1]["debit"], "250.50");
    assert_eq!(rows[1]["running_balance"], "1250.50");
    assert_eq!(rows[1]["department_id"], dept_id.to_string());
    assert_eq!(rows[1]["department_name"], "Operations");
    assert_eq!(rows[1]["location_id"], loc_id.to_string());
    assert_eq!(rows[1]["location_name"], "Makati HQ");
    assert_eq!(rows[1]["party_id"], party_id.to_string());
    assert_eq!(rows[1]["party_name"], "Acme Corp");

    // 3. Filters: department_ids + location_ids + sources + amount_min
    let filt_resp = app
        .get(format!(
            "/w/ledger-test-co/transactions?account_id={cash_id}&date_from=2026-11-01&date_to=2026-11-30&department_ids={dept_id}&location_ids={loc_id}&amount_min=200"
        ))
        .acting_as(&owner)
        .await;
    filt_resp.assert_status(200);
    let filt: Value = filt_resp.json();
    assert_eq!(filt["rows"].as_array().unwrap().len(), 1);
    assert_eq!(filt["rows"][0]["reference"], "INV-201");

    let src_resp = app
        .get(format!(
            "/w/ledger-test-co/transactions?account_id={cash_id}&date_from=2026-11-01&date_to=2026-11-30&sources=import"
        ))
        .acting_as(&owner)
        .await;
    src_resp.assert_status(200);
    let src_body: Value = src_resp.json();
    assert_eq!(src_body["rows"].as_array().unwrap().len(), 1);
    assert_eq!(src_body["rows"][0]["reference"], "BILL-99");
    // True chronological running_balance is preserved even when earlier Nov 5 row is filtered out
    assert_eq!(src_body["rows"][0]["running_balance"], "1150.25");

    // 4. Grouped Load More pagination endpoint
    let page1 = app
        .get(format!(
            "/w/ledger-test-co/transactions/grouped/{cash_id}?date_from=2026-11-01&date_to=2026-11-30&offset=0&limit=1"
        ))
        .acting_as(&owner)
        .await;
    page1.assert_status(200);
    let p1: Value = page1.json();
    assert_eq!(p1["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(p1["has_more"], true);

    let page2 = app
        .get(format!(
            "/w/ledger-test-co/transactions/grouped/{cash_id}?date_from=2026-11-01&date_to=2026-11-30&offset=1&limit=1"
        ))
        .acting_as(&owner)
        .await;
    page2.assert_status(200);
    let p2: Value = page2.json();
    assert_eq!(p2["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(p2["has_more"], false);

    // 5. Invalid date range returns 422
    let bad_resp = app
        .get("/w/ledger-test-co/transactions?date_from=2026-12-01&date_to=2026-11-01")
        .acting_as(&owner)
        .await;
    bad_resp.assert_status(422);

    // 6. Cross-workspace isolation
    let outsider = create_user("outsider-ledger@example.com", "Outsider").await;
    let deny = app
        .get(format!(
            "/w/ledger-test-co/transactions/grouped/{cash_id}?date_from=2026-11-01&date_to=2026-11-30"
        ))
        .acting_as(&outsider)
        .await;
    assert!(deny.status() == 403 || deny.status() == 404);
}

#[laravel::test]
async fn test_ledger_phase1_manila_trading_canonical_seed_and_matched_filter(app: Application) {
    seed_demo_workspaces().await.expect("seed demo");

    let demo_user: User = with_admin_context(async move || {
        db::query!("SELECT * FROM users WHERE email = 'demo@books.local'")
            .select_as()
            .await
            .map(|mut rows: Vec<User>| rows.remove(0))
    })
    .await
    .expect("load demo user");

    let resp = app
        .get("/w/manila-trading/transactions?date_from=2026-11-01&date_to=2026-11-30&matched=matched")
        .acting_as(&demo_user)
        .await;
    resp.assert_status(200);
    let body: Value = resp.json();
    let groups = body["groups"].as_array().unwrap();
    assert!(
        !groups.is_empty(),
        "Manila Trading Nov 2026 should have matched reconciliation rows"
    );
    for group in groups {
        for tx in group["transactions"].as_array().unwrap() {
            assert_eq!(tx["is_matched"], true);
        }
    }

    // Foreign-currency USD entry on Cash in Bank (Dec 2026) reports functional PHP debit
    // tying to running_balance, with original USD amount in foreign_debit.
    let dec_resp = app
        .get("/w/manila-trading/transactions?date_from=2026-12-01&date_to=2026-12-31")
        .acting_as(&demo_user)
        .await;
    dec_resp.assert_status(200);
    let dec_body: Value = dec_resp.json();
    let cash_in_bank_id = dec_body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["account_name"].as_str() == Some("Cash in Bank"))
        .and_then(|g| g["account_id"].as_str())
        .expect("Cash in Bank group in Dec 2026");

    let cib_resp = app
        .get(format!(
            "/w/manila-trading/transactions?account_id={cash_in_bank_id}&date_from=2026-12-01&date_to=2026-12-31"
        ))
        .acting_as(&demo_user)
        .await;
    cib_resp.assert_status(200);
    let cib_body: Value = cib_resp.json();
    assert_eq!(cib_body["opening_balance"].as_str(), Some("954520.00"));
    let usd_row = cib_body["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["currency_code"].as_str() == Some("USD"))
        .expect("Dec 1 USD row on Cash in Bank");
    assert_eq!(usd_row["debit"].as_str(), Some("58500.00"));
    assert_eq!(usd_row["foreign_debit"].as_str(), Some("1000.00"));
    assert_eq!(usd_row["running_balance"].as_str(), Some("1013020.00"));
}
