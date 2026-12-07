use app::accounting::{
    CreateFinancialAccountInput, CreateJournalInput, CreateReconciliationInput, FinancialAccountService,
    JournalLineInput, JournalService, PeriodCloseService, ReconciliationService, StatementLineInput, TransactionKind,
};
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

#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;

use pdf_fixtures::{PdfPageSpec, build_pdf, scanned_pdf};

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn dt(s: &str) -> Date {
    s.parse::<Date>().expect("valid ISO date")
}

async fn create_user(email: &str, name: &str) -> User {
    let pw = Password::from("SmartRecon!2026");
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

async fn reconciliation_match_count(reconciliation_id: Uuid) -> i64 {
    with_admin_context(async move || {
        db::query!("SELECT COUNT(*) FROM reconciliation_matches WHERE reconciliation_id = {reconciliation_id}")
            .scalar::<i64>()
            .await
    })
    .await
    .expect("match count")
    .unwrap_or(0)
}

fn build_multipart_smart_upload(
    filename: &str,
    content_type: &str,
    data: &[u8],
    fields: &[(&str, &str)],
) -> (String, Vec<u8>) {
    let boundary = "SMARTUPLOADBOUNDARY2026";
    let mut body = Vec::new();
    for (k, v) in fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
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
        }))
        .await;
    resp.assert_status(201);
    resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

#[laravel::test]
async fn match_suggestions_exceptions_and_auto_match_work_end_to_end(app: Application) {
    let owner = create_user("smart-owner@example.com", "Smart Owner").await;
    let accountant = create_user("smart-acct@example.com", "Smart Accountant").await;
    let viewer = create_user("smart-viewer@example.com", "Smart Viewer").await;
    let other_owner = create_user("smart-other@example.com", "Other Owner").await;

    let slug = "smart-recon-co";
    let ws_id = create_workspace(&app, &owner, "Smart Recon Co", slug).await;
    let other_ws_id = create_workspace(&app, &other_owner, "Other Co", "other-smart-co").await;
    let _ = other_ws_id;

    add_member(ws_id, accountant.id as i64, WorkspaceRole::Accountant).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let owner_id = owner.id as i64;

    let (fa_id, nov_rec_id, oct_rec_id, sl_exact, sl_past, sl_date_mismatch, sl_missing, sl_dup1, jl_exact, jl_past) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let bank_acct_id: Uuid =
                db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '10200' LIMIT 1")
                    .scalar()
                    .await?
                    .expect("10200 bank account");
            let offset_acct_id: Uuid =
                db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '40100' LIMIT 1")
                    .scalar()
                    .await?
                    .expect("40100 revenue account");

            let fa = FinancialAccountService::create(
                ws_id,
                "PHP",
                CreateFinancialAccountInput {
                    account_id: bank_acct_id,
                    name: "BPI Corporate Checking".to_string(),
                    institution_name: Some("BPI".to_string()),
                    account_mask: Some("8821".to_string()),
                    account_kind: "bank".to_string(),
                    currency_code: Some("PHP".to_string()),
                },
            )
            .await?;

            let post_bank = |date: Date, desc: &str, reference: Option<&str>, debit: Decimal, credit: Decimal| {
                let desc = desc.to_string();
                let reference = reference.map(ToString::to_string);
                async move {
                    JournalService::create_journal(
                        ws_id,
                        "PHP",
                        owner_id,
                        CreateJournalInput {
                            entry_date: date,
                            transaction_type: TransactionKind::Journal,
                            description: desc,
                            reference,
                            currency_code: "PHP".into(),
                            exchange_rate: None,
                            party_id: None,
                            idempotency_key: None,
                            lines: vec![
                                JournalLineInput {
                                    account_id: bank_acct_id,
                                    description: None,
                                    debit: debit.clone(),
                                    credit: credit.clone(),
                                    party_id: None,
                                    tax_code_id: None,
                                    dimension_id: None,
                                },
                                JournalLineInput {
                                    account_id: offset_acct_id,
                                    description: None,
                                    debit: credit,
                                    credit: debit,
                                    party_id: None,
                                    tax_code_id: None,
                                    dimension_id: None,
                                },
                            ],
                        },
                        true,
                    )
                    .await
                }
            };

            // 1. Completed October reconciliation to establish past-behaviour match history
            let j_oct = post_bank(
                dt("2026-10-15"),
                "PLDT Enterprise Fiber Monthly",
                Some("PLDT-OCT"),
                d("0"),
                d("4500.00"),
            )
            .await?;
            let oct_rec = ReconciliationService::create(
                ws_id,
                CreateReconciliationInput {
                    financial_account_id: fa.id,
                    statement_start_date: dt("2026-10-01"),
                    statement_end_date: dt("2026-10-31"),
                    beginning_balance: Some(d("100000.00")),
                    statement_ending_balance: d("95500.00"),
                },
            )
            .await?;
            let oct_lines = ReconciliationService::add_statement_lines(
                ws_id,
                oct_rec.id,
                vec![StatementLineInput {
                    transaction_date: dt("2026-10-15"),
                    description: "Auto-Debit PLDT Enterprise Fiber".into(),
                    reference: Some("PLDT-OCT".into()),
                    amount: d("-4500.00"),
                    external_id: None,
                    bbox: None,
                    page: None,
                }],
            )
            .await?;
            ReconciliationService::match_statement_line(
                ws_id,
                owner_id,
                oct_rec.id,
                oct_lines[0].id,
                vec![j_oct.lines[0].id],
            )
            .await?;
            ReconciliationService::finalize(ws_id, owner_id, oct_rec.id).await?;

            // 2. November journals
            let j_exact = post_bank(
                dt("2026-11-05"),
                "Client Retainer Invoice",
                Some("INV-2026-88"),
                d("25000.00"),
                d("0"),
            )
            .await?;
            // 2-day date diff, no ref, relies on past behaviour from October
            let j_past = post_bank(dt("2026-11-14"), "Fiber Internet Utility", None, d("0"), d("4500.00")).await?;
            // 6-day date diff -> should surface as date_mismatch exception, not exact_match
            let _j_mismatch = post_bank(dt("2026-11-10"), "Cloud Hosting Invoice", None, d("0"), d("1800.00")).await?;

            let nov_rec = ReconciliationService::create(
                ws_id,
                CreateReconciliationInput {
                    financial_account_id: fa.id,
                    statement_start_date: dt("2026-11-01"),
                    statement_end_date: dt("2026-11-30"),
                    beginning_balance: Some(d("95500.00")),
                    statement_ending_balance: d("114000.00"),
                },
            )
            .await?;

            let nov_lines = ReconciliationService::add_statement_lines(
                ws_id,
                nov_rec.id,
                vec![
                    StatementLineInput {
                        transaction_date: dt("2026-11-05"),
                        description: "PESONet Credit Client Retainer".into(),
                        reference: Some("INV-2026-88".into()),
                        amount: d("25000.00"),
                        external_id: Some("EXT-EXACT".into()),
                        bbox: None,
                        page: None,
                    },
                    StatementLineInput {
                        transaction_date: dt("2026-11-16"),
                        description: "Auto-Debit PLDT Enterprise Fiber".into(),
                        reference: None,
                        amount: d("-4500.00"),
                        external_id: None,
                        bbox: None,
                        page: None,
                    },
                    StatementLineInput {
                        transaction_date: dt("2026-11-16"),
                        description: "Cloud Hosting Charge".into(),
                        reference: None,
                        amount: d("-1800.00"),
                        external_id: None,
                        bbox: None,
                        page: None,
                    },
                    StatementLineInput {
                        transaction_date: dt("2026-11-20"),
                        description: "Bank Monthly Service Fee".into(),
                        reference: Some("FEE-11".into()),
                        amount: d("-250.00"),
                        external_id: None,
                        bbox: None,
                        page: None,
                    },
                    StatementLineInput {
                        transaction_date: dt("2026-11-22"),
                        description: "POS Duplicate Coffee".into(),
                        reference: None,
                        amount: d("-320.00"),
                        external_id: None,
                        bbox: None,
                        page: None,
                    },
                    StatementLineInput {
                        transaction_date: dt("2026-11-22"),
                        description: "POS Duplicate Coffee".into(),
                        reference: None,
                        amount: d("-320.00"),
                        external_id: None,
                        bbox: None,
                        page: None,
                    },
                ],
            )
            .await?;

            Ok((
                fa.id,
                nov_rec.id,
                oct_rec.id,
                nov_lines[0].id,
                nov_lines[1].id,
                nov_lines[2].id,
                nov_lines[3].id,
                nov_lines[4].id,
                j_exact.lines[0].id,
                j_past.lines[0].id,
            ))
        })
        .await
        .expect("seed smart recon fixture");

    // 1. Verify GET /reconciliations/{id} JSON returns match_suggestions & exceptions
    let show = app
        .get(format!("/w/{slug}/reconciliations/{nov_rec_id}"))
        .acting_as(&owner)
        .await;
    show.assert_status(200);
    let body: Value = show.json();

    let suggestions = body["match_suggestions"].as_array().expect("match_suggestions array");
    let exact_s = suggestions
        .iter()
        .find(|s| s["statement_line_id"] == json!(sl_exact))
        .expect("exact suggestion present");
    assert_eq!(exact_s["journal_line_id"], json!(jl_exact));
    assert_eq!(exact_s["confidence"], "high");
    assert_eq!(exact_s["exact_match"], true);
    let exact_codes: Vec<&str> = exact_s["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["code"].as_str())
        .collect();
    assert!(exact_codes.contains(&"exact_amount"));
    assert!(exact_codes.contains(&"exact_date"));
    assert!(exact_codes.contains(&"reference_match"));

    let past_s = suggestions
        .iter()
        .find(|s| s["statement_line_id"] == json!(sl_past))
        .expect("past behaviour suggestion present");
    assert_eq!(past_s["journal_line_id"], json!(jl_past));
    assert_eq!(past_s["exact_match"], true);
    let past_codes: Vec<&str> = past_s["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["code"].as_str())
        .collect();
    assert!(past_codes.contains(&"past_behavior"));

    let mismatch_s = suggestions
        .iter()
        .find(|s| s["statement_line_id"] == json!(sl_date_mismatch))
        .expect("date mismatch still suggested at lower confidence");
    assert_eq!(mismatch_s["exact_match"], false);

    let exceptions = body["exceptions"].as_array().expect("exceptions array");
    let ex_missing = exceptions
        .iter()
        .find(|e| e["kind"] == "missing_in_books" && e["statement_line_id"] == json!(sl_missing))
        .expect("missing_in_books exception");
    assert_eq!(ex_missing["severity"], "warning");
    assert_eq!(
        ex_missing["suggested_transaction"]["financial_account_id"],
        json!(fa_id)
    );
    assert_eq!(ex_missing["suggested_transaction"]["entry_date"], "2026-11-20");

    let ex_date = exceptions
        .iter()
        .find(|e| e["kind"] == "date_mismatch" && e["statement_line_id"] == json!(sl_date_mismatch))
        .expect("date_mismatch exception");
    assert_eq!(ex_date["date_diff_days"], 6);

    let dup_count = exceptions.iter().filter(|e| e["kind"] == "possible_duplicate").count();
    assert_eq!(dup_count, 2, "both duplicate statement lines flagged");

    // Dismissing one duplicate clears the duplicate exception for the remaining one
    app.post(format!(
        "/w/{slug}/reconciliations/{nov_rec_id}/statement-lines/{sl_dup1}/ignore"
    ))
    .acting_as(&accountant)
    .json(json!({ "ignored": true }))
    .await
    .assert_status(200);

    let after_ignore: Value = app
        .get(format!("/w/{slug}/reconciliations/{nov_rec_id}"))
        .acting_as(&owner)
        .await
        .json();
    assert_eq!(
        after_ignore["exceptions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "possible_duplicate")
            .count(),
        0,
        "ignoring one duplicate clears possible_duplicate on the remaining line"
    );

    // 2. RBAC, malformed body, & tenant isolation on POST /auto-match
    app.post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&owner)
        .header("content-type", "application/json")
        .body(b"{not-valid-json".to_vec())
        .await
        .assert_status(400);

    app.post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&owner)
        .header("content-type", "text/plain")
        .body(b"not-json".to_vec())
        .await
        .assert_status(415);

    let matches_before_form_probe = reconciliation_match_count(nov_rec_id).await;
    app.post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&owner)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(br#"{"min_confidence":"exact"}"#.to_vec())
        .await
        .assert_status(415);
    assert_eq!(reconciliation_match_count(nov_rec_id).await, matches_before_form_probe);

    app.post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&viewer)
        .json(json!({}))
        .await
        .assert_status(403);

    app.post(format!("/w/other-smart-co/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&other_owner)
        .json(json!({}))
        .await
        .assert_status(404);

    // 3. Auto-match exact matches atomically (should match sl_exact and sl_past, NOT sl_date_mismatch)
    let auto_resp = app
        .post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&accountant)
        .json(json!({ "min_confidence": "exact" }))
        .await;
    auto_resp.assert_status(200);
    let auto_json: Value = auto_resp.json();
    assert_eq!(auto_json["matched_count"], 2);
    assert_eq!(auto_json["skipped_count"], 0);
    assert_eq!(auto_json["matches"].as_array().unwrap().len(), 2);

    // Re-running with explicit already-matched + ignored pair counts both as skipped
    let replay_resp = app
        .post(format!("/w/{slug}/reconciliations/{nov_rec_id}/auto-match"))
        .acting_as(&accountant)
        .json(json!({
            "pairs": [
                { "statement_line_id": sl_exact, "journal_line_id": jl_exact },
                { "statement_line_id": sl_dup1, "journal_line_id": jl_past }
            ]
        }))
        .await;
    replay_resp.assert_status(200);
    let replay_json: Value = replay_resp.json();
    assert_eq!(replay_json["matched_count"], 0);
    assert_eq!(replay_json["skipped_count"], 2);

    // Finalized reconciliation rejects auto-match with 422
    app.post(format!("/w/{slug}/reconciliations/{oct_rec_id}/auto-match"))
        .acting_as(&owner)
        .json(json!({}))
        .await
        .assert_status(422);

    // 4. Month-by-month index (?year=YYYY and line counts)
    let idx = app
        .get(format!("/w/{slug}/reconciliations?year=2025"))
        .acting_as(&owner)
        .await;
    idx.assert_status(200);
    let idx_json: Value = idx.json();
    assert_eq!(idx_json["year"], 2025);
    let nov_summary = idx_json["reconciliations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(nov_rec_id))
        .expect("november summary in index");
    assert_eq!(nov_summary["statement_line_count"], 6);
    assert_eq!(nov_summary["matched_line_count"], 2);
    assert_eq!(nov_summary["unmatched_line_count"], 3); // 6 - 2 matched - 1 ignored
    assert_eq!(nov_summary["has_statement_document"], false);
}

#[laravel::test]
async fn smart_upload_detects_account_month_balance_and_commits_safely(app: Application) {
    let owner = create_user("upload-smart-owner@example.com", "Upload Owner").await;
    let viewer = create_user("upload-smart-viewer@example.com", "Upload Viewer").await;

    let slug = "smart-upload-co";
    let ws_id = create_workspace(&app, &owner, "Smart Upload Co", slug).await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let owner_id = owner.id as i64;

    let (fa_id, nov_rec_id, oct_rec_id) =
        with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
            let bank_acct_id: Uuid =
                db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = '10200' LIMIT 1")
                    .scalar()
                    .await?
                    .expect("10200 bank account");

            let fa = FinancialAccountService::create(
                ws_id,
                "PHP",
                CreateFinancialAccountInput {
                    account_id: bank_acct_id,
                    name: "BPI Corporate Checking".to_string(),
                    institution_name: Some("BPI".to_string()),
                    account_mask: Some("8821".to_string()),
                    account_kind: "bank".to_string(),
                    currency_code: Some("PHP".to_string()),
                },
            )
            .await?;

            // Finalized October reconciliation + closed period through 2026-09-30
            PeriodCloseService::close_period(ws_id, dt("2026-09-30"), owner_id).await?;

            let oct_rec = ReconciliationService::create(
                ws_id,
                CreateReconciliationInput {
                    financial_account_id: fa.id,
                    statement_start_date: dt("2026-10-01"),
                    statement_end_date: dt("2026-10-31"),
                    beginning_balance: Some(d("0")),
                    statement_ending_balance: d("0"),
                },
            )
            .await?;
            ReconciliationService::finalize(ws_id, owner_id, oct_rec.id).await?;

            let nov_rec = ReconciliationService::create(
                ws_id,
                CreateReconciliationInput {
                    financial_account_id: fa.id,
                    statement_start_date: dt("2026-11-01"),
                    statement_end_date: dt("2026-11-30"),
                    beginning_balance: Some(d("0")),
                    statement_ending_balance: d("954520.00"),
                },
            )
            .await?;

            Ok((fa.id, nov_rec.id, oct_rec.id))
        })
        .await
        .expect("seed smart upload fixture");
    let _ = oct_rec_id;

    let nov_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="400">
        <text>BPI Corporate Checking Account ****8821</text>
        <text>Statement Period: 2026-11-01 to 2026-11-30</text>
        <text>ENDING BALANCE: PHP 954,520.00</text>
    </svg>"#;

    // 1. Viewer is forbidden
    let (ct_v, body_v) = build_multipart_smart_upload("bpi_2026-11.svg", "image/svg+xml", nov_svg, &[]);
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&viewer)
        .header("content-type", &ct_v)
        .body(body_v)
        .await
        .assert_status(403);

    // 2. Dry-run probe detects account, year/month, ending balance, and existing in-progress reconciliation
    let (ct_p, body_p) =
        build_multipart_smart_upload("bpi_8821_2026-11.svg", "image/svg+xml", nov_svg, &[("commit", "false")]);
    let probe = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_p)
        .body(body_p)
        .await;
    probe.assert_status(200);
    let pj: Value = probe.json();
    assert_eq!(pj["detected_financial_account_id"], json!(fa_id));
    assert_eq!(pj["detected_financial_account_name"], "BPI Corporate Checking");
    assert_eq!(pj["detected_year"], 2026);
    assert_eq!(pj["detected_month"], 11);
    assert_eq!(pj["statement_start_date"], "2026-11-01");
    assert_eq!(pj["statement_end_date"], "2026-11-30");
    assert_eq!(pj["statement_ending_balance"], "954520.00");
    assert_eq!(pj["existing_reconciliation_id"], json!(nov_rec_id));
    assert_eq!(pj["existing_reconciliation_status"], "in_progress");
    assert_eq!(pj["confidence"], "high");

    // 3. Commit attaches to existing in-progress reconciliation (created: false)
    let (ct_c, body_c) =
        build_multipart_smart_upload("bpi_8821_2026-11.svg", "image/svg+xml", nov_svg, &[("commit", "true")]);
    let commit = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_c)
        .body(body_c)
        .await;
    commit.assert_status(200);
    let cj: Value = commit.json();
    assert_eq!(cj["reconciliation_id"], json!(nov_rec_id));
    assert_eq!(cj["created"], false);
    assert_eq!(cj["redirect_url"], format!("/w/{slug}/reconciliations/{nov_rec_id}"));
    assert_eq!(cj["matched_count"], 0);

    // Confirm index now reports has_statement_document = true
    let idx: Value = app
        .get(format!("/w/{slug}/reconciliations"))
        .acting_as(&owner)
        .await
        .json();
    let nov_row = idx["reconciliations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(nov_rec_id))
        .unwrap();
    assert_eq!(nov_row["has_statement_document"], true);

    // 4. Commit for brand-new month (December 2026) creates a new reconciliation (created: true)
    let dec_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="400">
        <text>BPI Corporate Checking Account ****8821</text>
        <text>Statement for December 2026</text>
        <text>CLOSING BALANCE 1,120,500.50</text>
    </svg>"#;
    let (ct_d, body_d) =
        build_multipart_smart_upload("bpi_dec_2026.svg", "image/svg+xml", dec_svg, &[("commit", "true")]);
    let dec_commit = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_d)
        .body(body_d)
        .await;
    dec_commit.assert_status(200);
    let dj: Value = dec_commit.json();
    assert_eq!(dj["created"], true);
    let dec_rec_id = dj["reconciliation_id"].as_str().unwrap();
    let dec_show: Value = app
        .get(format!("/w/{slug}/reconciliations/{dec_rec_id}"))
        .acting_as(&owner)
        .await
        .json();
    assert_eq!(dec_show["reconciliation"]["statement_start_date"], "2026-12-01");
    assert_eq!(dec_show["reconciliation"]["statement_end_date"], "2026-12-31");
    assert_eq!(
        dec_show["reconciliation"]["statement_ending_balance"],
        "1120500.50000000"
    );

    // 5. Commit against finalized October reconciliation is refused (422)
    let oct_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><text>BPI 8821 2026-10-01</text></svg>"#;
    let (ct_o, body_o) =
        build_multipart_smart_upload("bpi_2026-10.svg", "image/svg+xml", oct_svg, &[("commit", "true")]);
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_o)
        .body(body_o)
        .await
        .assert_status(422);

    // 6. Commit into a closed period (September 2026) is refused (422)
    let sep_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><text>BPI 8821 2026-09-15</text></svg>"#;
    let (ct_s, body_s) =
        build_multipart_smart_upload("bpi_2026-09.svg", "image/svg+xml", sep_svg, &[("commit", "true")]);
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_s)
        .body(body_s)
        .await
        .assert_status(422);

    // 7. Commit for a brand-new month WITHOUT readable ending balance or override is refused (422, never invents 0)
    let jan_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><text>BPI 8821 Statement for January 2027</text></svg>"#;
    let (ct_j, body_j) =
        build_multipart_smart_upload("bpi_2027-01.svg", "image/svg+xml", jan_svg, &[("commit", "true")]);
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_j)
        .body(body_j)
        .await
        .assert_status(422);

    // 8. Named statement month ("Statement for November 2026") wins over numeric issue date ("Issue Date: 2026-12-03")
    let issue_svg = br#"<svg xmlns="http://www.w3.org/2000/svg">
        <text>BPI 8821 Statement for November 2026</text>
        <text>Issue Date: 2026-12-03</text>
    </svg>"#;
    let (ct_i, body_i) =
        build_multipart_smart_upload("statement.svg", "image/svg+xml", issue_svg, &[("commit", "false")]);
    let issue_probe: Value = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_i)
        .body(body_i)
        .await
        .json();
    assert_eq!(issue_probe["detected_year"], 2026);
    assert_eq!(issue_probe["detected_month"], 11);

    // 9. Unreadable image fallback & non-statement rejection (TASK-17):
    // 9a. macOS screenshot PNG ("Screenshot 2026-12-06 at 7.33.58 PM.png") returns 200 with confidence="none" and all detected_* = null (never guesses 2026-12 from filename)
    let minimal_png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE,
    ];
    let (ct_png, body_png) = build_multipart_smart_upload(
        "Screenshot 2026-12-06 at 7.33.58 PM.png",
        "image/png",
        minimal_png,
        &[("commit", "false")],
    );
    let png_probe = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_png)
        .header("accept", "application/json")
        .body(body_png)
        .await;
    png_probe.assert_status(200);
    let png_json: Value = png_probe.json();
    assert_eq!(png_json["confidence"], "none");
    assert_eq!(png_json["detected_financial_account_id"], Value::Null);
    assert_eq!(png_json["detected_year"], Value::Null);
    assert_eq!(png_json["detected_month"], Value::Null);
    assert_eq!(png_json["statement_start_date"], Value::Null);
    assert_eq!(png_json["statement_end_date"], Value::Null);
    assert_eq!(png_json["statement_ending_balance"], Value::Null);

    // 9a-commit. Raster image with explicit manual overrides commits cleanly (e.g. phone photo of a BPI statement)
    let (ct_png_c, body_png_c) = build_multipart_smart_upload(
        "IMG_20261206_bpi_photo.png",
        "image/png",
        minimal_png,
        &[
            ("commit", "true"),
            ("financial_account_id", &fa_id.to_string()),
            ("statement_start_date", "2026-11-01"),
            ("statement_end_date", "2026-11-30"),
        ],
    );
    let png_commit = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_png_c)
        .header("accept", "application/json")
        .body(body_png_c)
        .await;
    png_commit.assert_status(200);

    // 9a-image-pdf. Image-only PDF (no readable human text) returns 200 with confidence="none" and null detections
    let image_only_pdf = scanned_pdf();
    let (ct_ipdf, body_ipdf) = build_multipart_smart_upload(
        "Screenshot 2026-12-06.pdf",
        "application/pdf",
        &image_only_pdf,
        &[("commit", "false")],
    );
    let ipdf_probe = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_ipdf)
        .header("accept", "application/json")
        .body(body_ipdf)
        .await;
    ipdf_probe.assert_status(200);
    let ipdf_json: Value = ipdf_probe.json();
    assert_eq!(ipdf_json["confidence"], "none");
    assert_eq!(ipdf_json["detected_year"], Value::Null);
    assert_eq!(ipdf_json["detected_financial_account_id"], Value::Null);

    // 9b. Non-statement SVG (benchmark table with date) is rejected with 422
    let benchmark_svg = br#"<svg xmlns="http://www.w3.org/2000/svg">
        <text>Raw single-isolate workerd serve results for benchmarks/compare/workers</text>
        <text>Counter page GET / 2,796 Req/s p50 5.30 ms p99 21.59 ms</text>
        <text>Run date 2026-12-06</text>
    </svg>"#;
    let (ct_bench, body_bench) = build_multipart_smart_upload(
        "Screenshot 2026-12-06 at 7.33.58 PM.svg",
        "image/svg+xml",
        benchmark_svg,
        &[("commit", "false")],
    );
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_bench)
        .header("accept", "application/json")
        .body(body_bench)
        .await
        .assert_status(422);

    // 9b2. Non-statement report with a single "Total deposits" label must not double-count substrings
    let single_label_svg = br#"<svg xmlns="http://www.w3.org/2000/svg">
        <text>Weekly KPI Snapshot - 2026-12-06</text>
        <text>Total deposits: 10,000</text>
    </svg>"#;
    let (ct_sl, body_sl) = build_multipart_smart_upload(
        "kpi-snapshot.svg",
        "image/svg+xml",
        single_label_svg,
        &[("commit", "false")],
    );
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_sl)
        .header("accept", "application/json")
        .body(body_sl)
        .await
        .assert_status(422);

    // 9c. Non-statement PDF (even with a date in filename & body) is rejected with 422
    let benchmark_pdf = build_pdf(vec![PdfPageSpec::text(
        612,
        792,
        &["Benchmark results 2026-12-06: 3,377 req/s"],
    )]);
    let (ct_bpdf, body_bpdf) = build_multipart_smart_upload(
        "Screenshot 2026-12-06.pdf",
        "application/pdf",
        &benchmark_pdf,
        &[("commit", "false")],
    );
    app.post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_bpdf)
        .header("accept", "application/json")
        .body(body_bpdf)
        .await
        .assert_status(422);

    // 9d. Valid text-based bank statement PDF still succeeds with high confidence
    let valid_pdf = build_pdf(vec![PdfPageSpec::text(
        612,
        792,
        &[
            "Statement of Account - BPI Corporate Checking ****8821",
            "Statement Period: November 2026",
            "Opening Balance: 686,900.00",
            "Ending Balance: 954,520.00",
        ],
    )]);
    let (ct_vpdf, body_vpdf) =
        build_multipart_smart_upload("statement.pdf", "application/pdf", &valid_pdf, &[("commit", "false")]);
    let vpdf_probe = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_vpdf)
        .body(body_vpdf)
        .await;
    vpdf_probe.assert_status(200);
    let vpdf_json: Value = vpdf_probe.json();
    assert_eq!(vpdf_json["detected_financial_account_id"], json!(fa_id));
    assert_eq!(vpdf_json["detected_year"], 2026);
    assert_eq!(vpdf_json["detected_month"], 11);
    assert_eq!(vpdf_json["statement_ending_balance"], "954520.00");
    assert_eq!(vpdf_json["confidence"], "high");

    // 9e. Valid bank statement SVG whose bank isn't linked yet still passes (200) so user can pick account
    let unlinked_stmt_svg = br#"<svg xmlns="http://www.w3.org/2000/svg">
        <text>UnionBank Business Checking - Statement of Account</text>
        <text>Statement Period: 2026-11-01 to 2026-11-30</text>
        <text>Opening Balance: 10,000.00 | Ending Balance: 12,500.00</text>
    </svg>"#;
    let (ct_u, body_u) = build_multipart_smart_upload(
        "unionbank_nov.svg",
        "image/svg+xml",
        unlinked_stmt_svg,
        &[("commit", "false")],
    );
    let u_probe = app
        .post(format!("/w/{slug}/reconciliations/smart-upload"))
        .acting_as(&owner)
        .header("content-type", &ct_u)
        .body(body_u)
        .await;
    u_probe.assert_status(200);
    let uj: Value = u_probe.json();
    assert_eq!(uj["detected_financial_account_id"], Value::Null);
    assert_eq!(uj["detected_year"], 2026);
    assert_eq!(uj["detected_month"], 11);
    assert_eq!(uj["statement_ending_balance"], "12500.00");
}
