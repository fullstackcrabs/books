use app::accounting::{CreateJournalInput, JournalLineInput, JournalService, PeriodCloseService, TransactionKind};
use app::models::{User, WorkspaceRole};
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

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn dt(s: &str) -> Date {
    s.parse::<Date>().expect("valid ISO date")
}

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("LedgerP3!2026");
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
async fn test_ledger_phase3_csv_export_and_financial_package_zip(app: Application) {
    let owner = create_user("p3-export-owner@example.com", "P3 Owner").await;
    let viewer = create_user("p3-export-viewer@example.com", "P3 Viewer").await;
    let owner_id = owner.id as i64;
    let viewer_id = viewer.id as i64;

    let ws_id = create_workspace(&app, &owner, "Ledger P3 Export Co", "ledger-p3-export").await;
    add_member(ws_id, viewer_id, WorkspaceRole::Viewer).await;

    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let rev_id = find_account_id(ws_id, owner_id, "40100").await;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dt("2026-12-05"),
                transaction_type: TransactionKind::PayIn,
                description: "=FORMULA_TEST, Client Payment".to_string(),
                reference: Some("  =REF_FORMULA".to_string()),
                party_id: None,
                currency_code: "PHP".to_string(),
                exchange_rate: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: bank_id,
                        debit: dec("12500.50"),
                        credit: dec("0"),
                        description: Some("Receipt".to_string()),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: rev_id,
                        debit: dec("0"),
                        credit: dec("12500.50"),
                        description: Some("Revenue".to_string()),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;
        Ok(())
    })
    .await
    .expect("seed export journal");

    // 1. Viewer can export CSV with exact decimals and formula-injection escaping
    let csv_resp = app
        .get(format!(
            "/w/ledger-p3-export/transactions/export.csv?account_id={bank_id}&date_from=2026-12-01&date_to=2026-12-31"
        ))
        .acting_as(&viewer)
        .await;
    csv_resp.assert_status(200);
    let csv_text = csv_resp.text();
    assert!(
        csv_text.starts_with(
            "Date,Entry #,Type,Status,Source,Party,Description,Reference,Category,Department,Location,Debit,Credit,Currency\r\n"
        ),
        "unexpected CSV header: {csv_text}"
    );
    assert!(csv_text.contains("12500.50"), "exact decimal must appear in CSV");
    assert!(
        csv_text.contains("\"'=FORMULA_TEST, Client Payment\""),
        "leading '=' must be formula-neutralized and comma-quoted: {csv_text}"
    );
    assert!(
        csv_text.contains("'  =REF_FORMULA"),
        "leading whitespace before '=' must be formula-neutralized: {csv_text}"
    );

    // 2. Viewer can download Financial Package ZIP containing all 5 exact-decimal CSVs
    let zip_resp = app
        .post("/w/ledger-p3-export/transactions/financial-package")
        .acting_as(&viewer)
        .json(json!({
            "date_from": "2026-12-01",
            "date_to": "2026-12-31",
            "include_transaction_list": true,
            "include_trial_balance": true,
            "include_profit_loss": true,
            "include_balance_sheet": true,
            "include_cash_flow": true
        }))
        .await;
    zip_resp.assert_status(200);
    let zip_lossy = zip_resp.text();
    assert!(
        zip_lossy.as_bytes().starts_with(b"PK\x03\x04"),
        "HTTP response must be a valid ZIP"
    );

    // Parse exact raw ZIP bytes from LedgerTransferService and verify exact decimals in each CSV entry
    let raw_zip: Vec<u8> = with_workspace_context(ws_id, Some(viewer_id), WorkspaceRole::Viewer, async move |_ctx| {
        let accounts: Vec<app::models::Account> =
            db::query!("SELECT * FROM accounts WHERE workspace_id = {ws_id} ORDER BY account_number ASC")
                .select_as()
                .await?;
        let lctx = app::accounting::LedgerReadContext {
            workspace_id: ws_id,
            functional_currency: "PHP",
            timezone: "Asia/Manila",
            accounts: &accounts,
            parties: &[],
            dimensions: &[],
        };
        app::accounting::LedgerTransferService::build_financial_package_zip(
            &lctx,
            &app::accounting::FinancialPackageRequest {
                date_from: "2026-12-01".to_string(),
                date_to: "2026-12-31".to_string(),
                include_transaction_list: true,
                include_trial_balance: true,
                include_profit_loss: true,
                include_balance_sheet: true,
                include_cash_flow: true,
            },
        )
        .await
    })
    .await
    .expect("build financial package ZIP");
    let mut entries = std::collections::HashMap::<String, String>::new();
    let mut i = 0usize;
    while i + 30 <= raw_zip.len() && &raw_zip[i..i + 4] == b"PK\x03\x04" {
        let comp_size = u32::from_le_bytes(raw_zip[i + 18..i + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(raw_zip[i + 26..i + 28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(raw_zip[i + 28..i + 30].try_into().unwrap()) as usize;
        let name_start = i + 30;
        let data_start = name_start + name_len + extra_len;
        let name = String::from_utf8(raw_zip[name_start..name_start + name_len].to_vec()).expect("utf8 name");
        let data = String::from_utf8(raw_zip[data_start..data_start + comp_size].to_vec()).expect("utf8 csv");
        entries.insert(name, data);
        i = data_start + comp_size;
    }
    for csv_name in [
        "transaction-list.csv",
        "trial-balance.csv",
        "profit-loss.csv",
        "balance-sheet.csv",
        "cash-flow.csv",
    ] {
        let content = entries
            .get(csv_name)
            .unwrap_or_else(|| panic!("ZIP missing {csv_name}"));
        assert!(
            content.contains("12500.50"),
            "{csv_name} must contain exact decimal 12500.50, got:\n{content}"
        );
    }

    // 3. All-false package request rejected with 422
    let empty_pkg = app
        .post("/w/ledger-p3-export/transactions/financial-package")
        .acting_as(&owner)
        .json(json!({
            "date_from": "2026-12-01",
            "date_to": "2026-12-31",
            "include_transaction_list": false,
            "include_trial_balance": false,
            "include_profit_loss": false,
            "include_balance_sheet": false,
            "include_cash_flow": false
        }))
        .await;
    empty_pkg.assert_status(422);
}

#[laravel::test]
async fn test_ledger_phase3_bank_and_journal_csv_imports(app: Application) {
    let owner = create_user("p3-imp-owner@example.com", "Imp Owner").await;
    let bookkeeper = create_user("p3-imp-bk@example.com", "Imp BK").await;
    let viewer = create_user("p3-imp-viewer@example.com", "Imp Viewer").await;
    let owner_id = owner.id as i64;
    let bk_id = bookkeeper.id as i64;
    let viewer_id = viewer.id as i64;

    let ws_id = create_workspace(&app, &owner, "Ledger P3 Import Co", "ledger-p3-import").await;
    let other_ws_id = create_workspace(&app, &owner, "Other Tenant Co", "ledger-p3-other").await;

    add_member(ws_id, bk_id, WorkspaceRole::Bookkeeper).await;
    add_member(ws_id, viewer_id, WorkspaceRole::Viewer).await;

    let bank_id = find_account_id(ws_id, owner_id, "10200").await;
    let exp_id = find_account_id(ws_id, owner_id, "60100").await;
    let rev_id = find_account_id(ws_id, owner_id, "40100").await;
    let other_bank_id = find_account_id(other_ws_id, owner_id, "10200").await;

    let (loc_id, party_a_id, party_b_id): (Uuid, Uuid, Uuid) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let dept_id = str::uuid();
            let loc_id = str::uuid();
            let party_a = str::uuid();
            let party_b = str::uuid();
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, code, name, dimension_type)
                 VALUES ({dept_id}, {ws_id}, 'OPS', 'Operations', 'department')"
            )
            .statement()
            .await?;
            db::query!(
                "INSERT INTO dimensions (id, workspace_id, code, name, dimension_type)
                 VALUES ({loc_id}, {ws_id}, 'MKT', 'Makati HQ', 'location')"
            )
            .statement()
            .await?;
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type)
                 VALUES ({party_a}, {ws_id}, 'Alpha Vendor', 'vendor')"
            )
            .statement()
            .await?;
            db::query!(
                "INSERT INTO parties (id, workspace_id, name, party_type)
                 VALUES ({party_b}, {ws_id}, 'Beta Customer', 'customer')"
            )
            .statement()
            .await?;

            PeriodCloseService::close_period(ws_id, dt("2026-10-31"), owner_id).await?;
            Ok((loc_id, party_a, party_b))
        })
        .await
        .expect("seed dimensions, parties & period close");

    // 1. Viewer blocked (403) on bank & journal imports
    let v_bank = app
        .post("/w/ledger-p3-import/transactions/import/bank/validate")
        .acting_as(&viewer)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "rows": []
        }))
        .await;
    v_bank.assert_status(403);

    // 2. Bookkeeper blocked (403) when post=true
    let bk_post = app
        .post("/w/ledger-p3-import/transactions/import/bank/commit")
        .acting_as(&bookkeeper)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "post": true,
            "rows": []
        }))
        .await;
    bk_post.assert_status(403);

    // 3. Cross-tenant account rejected in bank import commit
    let xtenant = app
        .post("/w/ledger-p3-import/transactions/import/bank/commit")
        .acting_as(&owner)
        .json(json!({
            "bank_account_id": other_bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "rows": [{ "row": 1, "date": "2026-12-01", "amount": "100.00", "description": "Cross tenant" }]
        }))
        .await;
    xtenant.assert_status(422);

    // 4. Bank validate detects closed period & valid rows cleanly
    let bank_rows = json!([
        {
            "row": 1,
            "date": "2026-12-02",
            "amount": "5,250.75",
            "description": "Client wire receipt",
            "category_id": rev_id,
            "department": "Operations",
            "location": "Makati HQ"
        },
        {
            "row": 2,
            "date": "2026-12-03",
            "amount": "-1,100.25",
            "description": "Office supplies purchase"
        },
        {
            "row": 3,
            "date": "2026-10-15",
            "amount": "-500.00",
            "description": "Closed period entry"
        }
    ]);

    let val_resp = app
        .post("/w/ledger-p3-import/transactions/import/bank/validate")
        .acting_as(&bookkeeper)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "rows": bank_rows
        }))
        .await;
    val_resp.assert_status(200);
    let val_body: Value = val_resp.json();
    assert_eq!(val_body["valid_count"], 2);
    assert_eq!(val_body["invalid_count"], 1);
    assert_eq!(val_body["rows"][0]["normalized_amount"], "5250.75");
    assert_eq!(val_body["rows"][1]["normalized_amount"], "-1100.25");
    assert_eq!(val_body["rows"][2]["valid"], false);

    // 5. Bank commit (owner, post=true) imports 2 valid rows and rejects closed-period row via SAVEPOINT
    let commit_resp = app
        .post("/w/ledger-p3-import/transactions/import/bank/commit")
        .acting_as(&owner)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "post": true,
            "rows": bank_rows
        }))
        .await;
    commit_resp.assert_status(200);
    let commit_body: Value = commit_resp.json();
    assert_eq!(commit_body["imported"], 2);
    assert_eq!(commit_body["failed"], 1);
    assert_eq!(commit_body["total"], 3);

    let (import_count, loc_lines): (i64, i64) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let ic: i64 = db::query!(
                "SELECT COUNT(*) FROM journal_headers
                 WHERE workspace_id = {ws_id} AND source = 'import' AND status = 'posted'"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let ll: i64 = db::query!(
                "SELECT COUNT(*) FROM journal_lines
                 WHERE workspace_id = {ws_id} AND location_dimension_id = {loc_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok((ic, ll))
        })
        .await
        .expect("verify bank import");
    assert_eq!(import_count, 2);
    assert_eq!(loc_lines, 2);

    // 5b. Re-committing the exact same bank CSV is idempotent after transient replay state expiry
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE operation_idempotency
             SET expires_at = now() - INTERVAL '1 minute'
             WHERE workspace_id = {ws_id} AND operation = 'journal.create'"
        )
        .update()
        .await?;
        Ok(())
    })
    .await
    .expect("expire journal replay state");

    let bank_recommit = app
        .post("/w/ledger-p3-import/transactions/import/bank/commit")
        .acting_as(&owner)
        .json(json!({
            "bank_account_id": bank_id,
            "default_category_id": exp_id,
            "date_format": "YYYY-MM-DD",
            "positive_is_inflow": true,
            "post": true,
            "rows": bank_rows
        }))
        .await;
    bank_recommit.assert_status(200);
    let bank_recommit_body: Value = bank_recommit.json();
    assert_eq!(
        bank_recommit_body["results"][0]["entry_number"],
        commit_body["results"][0]["entry_number"]
    );
    let import_count_after: i64 =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let ic: i64 = db::query!(
                "SELECT COUNT(*) FROM journal_headers
                 WHERE workspace_id = {ws_id} AND source = 'import' AND status = 'posted'"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            Ok(ic)
        })
        .await
        .expect("recount bank imports");
    assert_eq!(import_count_after, 2, "bank re-commit must not create duplicates");

    // 6. Journal CSV validate & commit: groups by reference_number, rejects unbalanced & closed periods,
    // preserves per-line party_id, enforces RBAC for post=true, and is idempotent on re-commit
    let j_rows = json!([
        {
            "row": 1,
            "reference_number": "JV-BAL-01",
            "date": "12/04/2026",
            "category_number": "60100",
            "party": "Alpha Vendor",
            "department": "Operations",
            "location": "Makati HQ",
            "debit": "3,400.00",
            "credit": "0",
            "memo": "Accrued expense"
        },
        {
            "row": 2,
            "reference_number": "JV-BAL-01",
            "date": "12/04/2026",
            "category_number": "10200",
            "party": "Beta Customer",
            "debit": "0",
            "credit": "3,400.00",
            "memo": "Accrued expense"
        },
        {
            "row": 3,
            "reference_number": "JV-UNBAL-02",
            "date": "12/04/2026",
            "category_number": "60100",
            "debit": "100.00",
            "credit": "0"
        },
        {
            "row": 4,
            "reference_number": "JV-UNBAL-02",
            "date": "12/04/2026",
            "category_number": "10200",
            "debit": "0",
            "credit": "90.00"
        },
        {
            "row": 5,
            "reference_number": "JV-CLOSED-03",
            "date": "10/15/2026",
            "category_number": "60100",
            "debit": "50.00",
            "credit": "0"
        },
        {
            "row": 6,
            "reference_number": "JV-CLOSED-03",
            "date": "10/15/2026",
            "category_number": "10200",
            "debit": "0",
            "credit": "50.00"
        }
    ]);

    let j_val = app
        .post("/w/ledger-p3-import/transactions/import/journals/validate")
        .acting_as(&bookkeeper)
        .json(json!({
            "date_format": "MM/DD/YYYY",
            "rows": j_rows
        }))
        .await;
    j_val.assert_status(200);
    let j_val_body: Value = j_val.json();
    assert_eq!(j_val_body["valid_count"], 1);
    assert_eq!(j_val_body["invalid_count"], 2);
    assert_eq!(j_val_body["groups"][0]["valid"], true);
    assert_eq!(j_val_body["groups"][0]["entry_date"], "2026-12-04");
    assert_eq!(j_val_body["groups"][1]["valid"], false);
    assert_eq!(j_val_body["groups"][2]["valid"], false);

    // Bookkeeper cannot commit journals with post=true (403)
    app.post("/w/ledger-p3-import/transactions/import/journals/commit")
        .acting_as(&bookkeeper)
        .json(json!({
            "date_format": "MM/DD/YYYY",
            "post": true,
            "rows": j_rows
        }))
        .await
        .assert_status(403);

    // Bookkeeper commits as draft (post=false); closed-period and unbalanced groups fail
    let j_commit = app
        .post("/w/ledger-p3-import/transactions/import/journals/commit")
        .acting_as(&bookkeeper)
        .json(json!({
            "date_format": "MM/DD/YYYY",
            "post": false,
            "rows": j_rows
        }))
        .await;
    j_commit.assert_status(200);
    let j_commit_body: Value = j_commit.json();
    assert_eq!(j_commit_body["imported"], 1);
    assert_eq!(j_commit_body["failed"], 2);
    assert_eq!(j_commit_body["total"], 3);
    assert_eq!(j_commit_body["results"][0]["success"], true);
    assert_eq!(j_commit_body["results"][1]["success"], false);
    assert_eq!(j_commit_body["results"][2]["success"], false);

    // Verify per-line party_id preserved independently
    let line_parties: Vec<Option<Uuid>> =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let rows: Vec<(Option<Uuid>,)> = db::query!(
                "SELECT jl.party_id
                 FROM journal_lines jl
                 JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 WHERE jh.workspace_id = {ws_id} AND jh.reference = 'JV-BAL-01'
                 ORDER BY jl.line_number ASC"
            )
            .select_as()
            .await?;
            Ok(rows.into_iter().map(|(p,)| p).collect())
        })
        .await
        .expect("check per-line parties");
    assert_eq!(line_parties, vec![Some(party_a_id), Some(party_b_id)]);

    // Re-committing the exact same journal CSV is idempotent (no duplicate draft)
    let j_recommit = app
        .post("/w/ledger-p3-import/transactions/import/journals/commit")
        .acting_as(&bookkeeper)
        .json(json!({
            "date_format": "MM/DD/YYYY",
            "post": false,
            "rows": j_rows
        }))
        .await;
    j_recommit.assert_status(200);
    let j_recommit_body: Value = j_recommit.json();
    assert_eq!(
        j_recommit_body["results"][0]["entry_number"],
        j_commit_body["results"][0]["entry_number"]
    );
    let j_draft_count: i64 = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let cnt: i64 = db::query!(
            "SELECT COUNT(*) FROM journal_headers
                 WHERE workspace_id = {ws_id} AND reference = 'JV-BAL-01'"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        Ok(cnt)
    })
    .await
    .expect("recount journal drafts");
    assert_eq!(j_draft_count, 1, "journal re-commit must not create duplicates");

    // 7. Regression checks for parser & dimension hardening
    assert!(app::accounting::parse_import_decimal("123,45").is_err());
    assert!(app::accounting::parse_import_decimal("1,234.56").is_ok());
    assert!(app::accounting::parse_import_decimal("0.123456789").is_err());
    assert!(app::accounting::parse_import_decimal("0.12345678").is_ok());
    assert!(app::accounting::parse_import_decimal("1e-9").is_err());
    assert!(app::accounting::parse_import_decimal("1E-9").is_err());
    assert!(app::accounting::parse_import_decimal("1e+8").is_err());
    assert!(app::accounting::parse_import_decimal("1E2").is_err());
    assert!(app::accounting::parse_import_date("67562-01-01", "YYYY-MM-DD").is_err());
    assert!(app::accounting::parse_import_date("2026-257-01", "YYYY-MM-DD").is_err());
    assert!(app::accounting::parse_import_date("Dec 5, 26", "MMM D, YYYY").is_err());
    assert!(app::accounting::parse_import_date("Dec 5, 2026", "MMM D, YYYY").is_ok());
}
