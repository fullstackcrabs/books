use std::net::IpAddr;

use laravel::broadcast;
use laravel::db;
use laravel::hash;
use laravel::http::client;
use laravel::numeric::Decimal;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, civil::Date};
use serde_json::json;

use app::accounting::{
    CanonicalSubtype, CoaPreset, CreateFinancialAccountInput, CreateJournalInput, CreateReconciliationInput,
    FinancialAccountService, JournalLineInput, JournalService, ReconciliationService, ReportService,
    StatementLineInput, TaxExportService, TransactionKind, UpdateFinancialAccountInput, apply_coa_preset,
    seed_ph_bir_tax_codes,
};
use app::events::JournalPosted;
use app::jobs::DeliverWebhookJob;
use app::models::{User, WorkspaceRole};
use app::routes::channels::can_subscribe_workspace;
use app::tenancy::{with_admin_context, with_workspace_context};
use app::webhooks::{
    CreateWebhookEndpointInput, DEFAULT_REPLAY_WINDOW_SECS, WebhookService, WorkspaceApiTokenService, is_blocked_ip,
    sign_payload, validate_webhook_url, verify_signature,
};

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn dt(s: &str) -> Date {
    s.parse::<Date>().expect("valid ISO date")
}

async fn setup_workspace(email: &str, slug: &str, preset: CoaPreset) -> laravel::Result<(i64, Uuid)> {
    let pw_hash = hash::make("password123").await?;
    let ws_id = str::uuid();
    let member_id = str::uuid();
    let email_owned = email.to_string();
    let slug_owned = slug.to_string();

    let user_id: i64 = with_admin_context(async move || {
        let uid: i64 = db::query!(
            "INSERT INTO users (name, email, password, email_verified_at, created_at, updated_at)
             VALUES ('Phase 3 Owner', {email_owned}, {pw_hash}, now(), now(), now())
             RETURNING id"
        )
        .scalar()
        .await?
        .expect("user id");

        db::query!(
            "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, tax_id, created_by)
             VALUES ({ws_id}, 'Phase 3 Co', {slug_owned}, 'PHP', 'Asia/Manila', '123-456-789-000', {uid})"
        )
        .insert()
        .await?;

        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {uid}, 'owner')"
        )
        .insert()
        .await?;

        Ok(uid)
    })
    .await?;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        apply_coa_preset(ws_id, "PHP", preset).await?;
        if preset == CoaPreset::PhilippinesSmb {
            seed_ph_bir_tax_codes(ws_id).await?;
        }
        Ok(())
    })
    .await?;

    Ok((user_id, ws_id))
}

async fn create_test_user(email: &str) -> laravel::Result<i64> {
    let pw_hash = hash::make("password123").await?;
    let email_owned = email.to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO users (name, email, password, email_verified_at, created_at, updated_at)
             VALUES ('Webhook Test User', {email_owned}, {pw_hash}, now(), now(), now())
             RETURNING id"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("failed to create webhook test user"))
    })
    .await
}

async fn add_workspace_member(ws_id: Uuid, user_id: i64, role: WorkspaceRole) -> laravel::Result<()> {
    let member_id = str::uuid();
    let role = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {user_id}, {role})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

async fn account_id_by_number(ws_id: Uuid, number: &str) -> laravel::Result<Uuid> {
    let number_owned = number.to_string();
    let id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = {number_owned}")
            .scalar()
            .await?
            .expect("account id");
    Ok(id)
}

#[laravel::test]
async fn reconciliation_clearing_exclusivity_split_sign_guard_ignore_and_finalize_guards(
    _app: Application,
) -> laravel::Result<()> {
    let _b = broadcast::fake();
    let _q = queue::fake();
    let (user_id, ws_id) = setup_workspace("rec@example.com", "rec-co", CoaPreset::PhilippinesSmb).await?;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let bank_id = account_id_by_number(ws_id, "10200").await?;
        let cash_id = account_id_by_number(ws_id, "10100").await?;
        let ap_id = account_id_by_number(ws_id, "20100").await?;
        let sales_id = account_id_by_number(ws_id, "40100").await?;
        let rent_id = account_id_by_number(ws_id, "60100").await?;

        // Bank financial account cannot link to a liability account (A5.5)
        let bad_link = FinancialAccountService::create(
            ws_id,
            "PHP",
            CreateFinancialAccountInput {
                account_id: ap_id,
                name: "Invalid Bank".into(),
                institution_name: None,
                account_mask: None,
                account_kind: "bank".into(),
                currency_code: Some("PHP".into()),
            },
        )
        .await;
        assert!(bad_link.is_err(), "bank financial account must require asset ledger account");

        let fa = FinancialAccountService::create(
            ws_id,
            "PHP",
            CreateFinancialAccountInput {
                account_id: bank_id,
                name: "BDO Checking".into(),
                institution_name: Some("BDO".into()),
                account_mask: Some("1234".into()),
                account_kind: "bank".into(),
                currency_code: Some("PHP".into()),
            },
        )
        .await?;

        // Post 4 transactions hitting bank_id: +1000, +600, +400, -200 (uncleared)
        let post_bank = |date: Date, desc: String, bank_debit: Decimal, bank_credit: Decimal, offset_id: Uuid| async move {
            JournalService::create_journal(
                ws_id,
                "PHP",
                user_id,
                CreateJournalInput {
                    entry_date: date,
                    transaction_type: TransactionKind::Journal,
                    description: desc,
                    reference: None,
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: bank_id,
                            description: None,
                            debit: bank_debit.clone(),
                            credit: bank_credit.clone(),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: offset_id,
                            description: None,
                            debit: bank_credit,
                            credit: bank_debit,
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await
        };

        let j1 = post_bank(dt("2026-02-02"), "Deposit 1".into(), d("1000"), d("0"), sales_id).await?;
        let j2 = post_bank(dt("2026-02-05"), "Deposit 2a".into(), d("600"), d("0"), sales_id).await?;
        let j3 = post_bank(dt("2026-02-05"), "Deposit 2b".into(), d("400"), d("0"), sales_id).await?;
        let j4 = post_bank(dt("2026-02-20"), "Uncleared rent".into(), d("0"), d("200"), rent_id).await?;

        let jl1 = j1.lines[0].id;
        let jl2 = j2.lines[0].id;
        let jl3 = j3.lines[0].id;
        let jl4 = j4.lines[0].id;

        let rec = ReconciliationService::create(
            ws_id,
            CreateReconciliationInput {
                financial_account_id: fa.id,
                statement_start_date: dt("2026-02-01"),
                statement_end_date: dt("2026-02-28"),
                beginning_balance: Some(d("0")),
                statement_ending_balance: d("2000"),
            },
        )
        .await?;

        let stmt_lines = ReconciliationService::add_statement_lines(
            ws_id,
            rec.id,
            vec![
                StatementLineInput {
                    transaction_date: dt("2026-02-02"),
                    description: "Wire 1".into(),
                    reference: None,
                    amount: d("1000"),
                    external_id: None,
                    bbox: None,
                    page: None,
                },
                StatementLineInput {
                    transaction_date: dt("2026-02-05"),
                    description: "Batch deposit".into(),
                    reference: None,
                    amount: d("1000"),
                    external_id: None,
                    bbox: None,
                    page: None,
                },
                StatementLineInput {
                    transaction_date: dt("2026-02-10"),
                    description: "Duplicate bank feed line".into(),
                    reference: None,
                    amount: d("400"),
                    external_id: None,
                    bbox: None,
                    page: None,
                },
            ],
        )
        .await?;

        // 1:1 match
        ReconciliationService::match_statement_line(ws_id, user_id, rec.id, stmt_lines[0].id, vec![jl1]).await?;

        // Mixed-sign split (+600 and -200) must be rejected even though 600 - 200 == 400 (A5.4)
        let mixed_sign =
            ReconciliationService::match_statement_line(ws_id, user_id, rec.id, stmt_lines[2].id, vec![jl2, jl4]).await;
        assert!(mixed_sign.is_err(), "mixed-sign split must be rejected");

        // Match stmt_lines[2] to jl3 (+400), then ignore stmt_lines[2] -> must release jl3 claim (A5.6)
        ReconciliationService::match_statement_line(ws_id, user_id, rec.id, stmt_lines[2].id, vec![jl3]).await?;
        let ignored = ReconciliationService::set_statement_line_ignored(ws_id, rec.id, stmt_lines[2].id, true).await?;
        assert!(ignored.is_ignored);

        // Matching an ignored statement line must be rejected
        let match_ignored =
            ReconciliationService::match_statement_line(ws_id, user_id, rec.id, stmt_lines[2].id, vec![jl3]).await;
        assert!(match_ignored.is_err(), "matching an ignored line must fail");

        // 1:N same-sign split on stmt_lines[1] (+600 + +400 = +1000) succeeds because jl3 was released!
        let split_matches =
            ReconciliationService::match_statement_line(ws_id, user_id, rec.id, stmt_lines[1].id, vec![jl2, jl3])
                .await?;
        assert_eq!(split_matches.len(), 2);

        // Global clearing exclusivity: a second reconciliation cannot double-clear jl1 (A5.1)
        let rec2 = ReconciliationService::create(
            ws_id,
            CreateReconciliationInput {
                financial_account_id: fa.id,
                statement_start_date: dt("2026-03-01"),
                statement_end_date: dt("2026-03-31"),
                beginning_balance: Some(d("2000")),
                statement_ending_balance: d("3000"),
            },
        )
        .await?;
        let rec2_lines = ReconciliationService::add_statement_lines(
            ws_id,
            rec2.id,
            vec![StatementLineInput {
                transaction_date: dt("2026-03-02"),
                description: "Double-clear attempt".into(),
                reference: None,
                amount: d("1000"),
                external_id: None,
                bbox: None,
                page: None,
            }],
        )
        .await?;
        let double_clear =
            ReconciliationService::match_statement_line(ws_id, user_id, rec2.id, rec2_lines[0].id, vec![jl1]).await;
        assert!(double_clear.is_err(), "double-clearing a journal line must fail");

        // Finalize rec: beginning (0) + cleared (2000) == ending (2000), uncleared == -200
        let finalized = ReconciliationService::finalize(ws_id, user_id, rec.id).await?;
        assert_eq!(finalized.status, "completed");
        assert_eq!(finalized.cleared_balance, Some(d("2000")));
        assert_eq!(finalized.uncleared_total, Some(d("-200")));

        // Repointing financial account while finalized reconciliation exists must fail (A5.5)
        let repoint = FinancialAccountService::update(
            ws_id,
            fa.id,
            UpdateFinancialAccountInput {
                account_id: Some(cash_id),
                name: "BDO Checking".into(),
                institution_name: Some("BDO".into()),
                account_mask: Some("1234".into()),
                is_active: Some(true),
            },
        )
        .await;
        assert!(
            repoint.is_err(),
            "repointing financial account with finalized reconciliation must fail"
        );

        // Voiding a journal cleared in a finalized reconciliation must fail until reopened
        let void_cleared = JournalService::void_journal(ws_id, user_id, j1.header.id).await;
        assert!(void_cleared.is_err(), "voiding cleared journal must fail while finalized");

        // Reopen reconciliation -> allows voiding/amending again
        let reopened = ReconciliationService::reopen(ws_id, user_id, rec.id, "Fix duplicate entry").await?;
        assert_eq!(reopened.status, "in_progress");

        Ok(())
    })
    .await?;

    Ok(())
}

#[laravel::test]
async fn financial_reports_point_in_time_balance_sheet_cash_flow_exhaustiveness_and_tax_summary(
    app: Application,
) -> laravel::Result<()> {
    let _b = broadcast::fake();
    let _q = queue::fake();
    let (user_id, ws_id) = setup_workspace("rep@example.com", "rep-co", CoaPreset::PhilippinesSmb).await?;

    // 1. 100% Cash Flow subtype coverage across CanonicalSubtype::ALL and every seeded COA account
    for sub in CanonicalSubtype::ALL {
        let _ = sub.cash_flow_section();
    }

    let api_token = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        #[derive(db::FromRow)]
        struct SubtypeRow {
            subtype: Option<String>,
        }
        let seeded_subtypes: Vec<SubtypeRow> = db::query!("SELECT subtype FROM accounts WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;
        for row in seeded_subtypes {
            if let Some(st) = row.subtype {
                assert!(
                    st.parse::<CanonicalSubtype>().is_ok(),
                    "Seeded COA subtype '{st}' must be covered by CanonicalSubtype"
                );
            }
        }

        let bank_id = account_id_by_number(ws_id, "10200").await?;
        let equity_id = account_id_by_number(ws_id, "30100").await?;
        let sales_id = account_id_by_number(ws_id, "40100").await?;
        let out_vat_id = account_id_by_number(ws_id, "21100").await?;
        let rent_id = account_id_by_number(ws_id, "60100").await?;

        let vat12_id: Uuid = db::query!("SELECT id FROM tax_codes WHERE workspace_id = {ws_id} AND code = 'VAT-12'")
            .scalar()
            .await?
            .expect("VAT-12 tax code");

        // Jan 5: Owner capital contribution 10,000 -> establishes Beginning Cash for Feb!
        JournalService::create_journal(
            ws_id,
            "PHP",
            user_id,
            CreateJournalInput {
                entry_date: dt("2026-01-05"),
                transaction_type: TransactionKind::Journal,
                description: "Owner capital".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: bank_id,
                        description: None,
                        debit: d("10000"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: equity_id,
                        description: None,
                        debit: d("0"),
                        credit: d("10000"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;

        // Feb 10: VATable sale 10,000 + 1,200 Output VAT = 11,200 Cash
        JournalService::create_journal(
            ws_id,
            "PHP",
            user_id,
            CreateJournalInput {
                entry_date: dt("2026-02-10"),
                transaction_type: TransactionKind::Journal,
                description: "VATable sale".into(),
                reference: Some("OR-001".into()),
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: bank_id,
                        description: None,
                        debit: d("11200"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: sales_id,
                        description: None,
                        debit: d("0"),
                        credit: d("10000"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: out_vat_id,
                        description: Some("12% Output VAT".into()),
                        debit: d("0"),
                        credit: d("1200"),
                        party_id: None,
                        tax_code_id: Some(vat12_id),
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;

        // Feb 15: Rent expense 2,000
        JournalService::create_journal(
            ws_id,
            "PHP",
            user_id,
            CreateJournalInput {
                entry_date: dt("2026-02-15"),
                transaction_type: TransactionKind::Journal,
                description: "Feb rent".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: rent_id,
                        description: None,
                        debit: d("2000"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: bank_id,
                        description: None,
                        debit: d("0"),
                        credit: d("2000"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;

        // Feb 20: Sale 5,000 that is later voided on 2026-03-05
        let voided_later = JournalService::create_journal(
            ws_id,
            "PHP",
            user_id,
            CreateJournalInput {
                entry_date: dt("2026-02-20"),
                transaction_type: TransactionKind::Journal,
                description: "Sale voided in March".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: bank_id,
                        description: None,
                        debit: d("5000"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: sales_id,
                        description: None,
                        debit: d("0"),
                        credit: d("5000"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            true,
        )
        .await?;
        JournalService::void_journal(ws_id, user_id, voided_later.header.id).await?;

        // Trial Balance (excludes voided)
        let tb = ReportService::trial_balance(ws_id, None, dt("2026-02-28")).await?;
        assert!(tb.is_balanced);
        assert_eq!(tb.total_debits, tb.total_credits);
        assert!(ReportService::trial_balance_csv(&tb).contains("10200"));

        // Profit & Loss for Feb: revenue 10,000 - rent 2,000 = 8,000 net income
        let pnl = ReportService::profit_and_loss(ws_id, dt("2026-02-01"), dt("2026-02-28")).await?;
        assert_eq!(pnl.total_revenue, d("10000"));
        assert_eq!(pnl.total_expenses, d("2000"));
        assert_eq!(pnl.net_income, d("8000"));

        // Point-in-time Balance Sheet:
        // void_journal set voided_at = now() (after 2026-02-28), so as of 2026-02-28 it WAS still posted (+5,000 cash & earnings)!
        let bs_feb = ReportService::balance_sheet(ws_id, dt("2026-02-28")).await?;
        assert!(bs_feb.is_balanced);
        assert_eq!(bs_feb.total_assets, d("24200"));
        assert_eq!(bs_feb.total_liabilities, d("1200"));
        assert_eq!(bs_feb.total_equity, d("23000"));

        // As of 2026-12-31 (after voided_at), that journal IS voided -> assets = 19,200, liabilities = 1,200, equity = 18,000
        let bs_eoy = ReportService::balance_sheet(ws_id, dt("2026-12-31")).await?;
        assert!(bs_eoy.is_balanced);
        assert_eq!(bs_eoy.total_assets, d("19200"));
        assert_eq!(bs_eoy.total_liabilities, d("1200"));
        assert_eq!(bs_eoy.total_equity, d("18000"));

        // General Ledger for bank_id in Feb: opening = 10,000, closing = 19,200
        let gl = ReportService::general_ledger(ws_id, Some(bank_id), dt("2026-02-01"), dt("2026-02-28")).await?;
        assert_eq!(gl.accounts.len(), 1);
        assert_eq!(gl.accounts[0].opening_balance, d("10000"));
        assert_eq!(gl.accounts[0].closing_balance, d("19200"));
        assert!(ReportService::general_ledger_csv(&gl).contains("OR-001"));

        // Cash Flow for Feb: beginning_cash = 10,000 (not 0!), operating = 8,000 + 1,200 = 9,200, ending = 19,200
        let cf = ReportService::cash_flow(ws_id, dt("2026-02-01"), dt("2026-02-28")).await?;
        assert!(cf.is_reconciled);
        assert_eq!(cf.beginning_cash, d("10000"));
        assert_eq!(cf.net_income, d("8000"));
        assert_eq!(cf.operating_cash_flow, d("9200"));
        assert_eq!(cf.ending_cash, d("19200"));
        assert_eq!(cf.actual_ending_cash, d("19200"));

        // Tax summary for buwiz-forms: Δ output_vat control account == Σ VAT12 lines (1,200)
        let tax = TaxExportService::tax_summary(ws_id, dt("2026-02-01"), dt("2026-02-28")).await?;
        assert_eq!(tax.output_vat_total, d("1200"));
        assert_eq!(tax.net_vat_payable, d("1200"));
        let out_vat_delta = tax
            .control_account_deltas
            .iter()
            .find(|c| c.source_key == "output_vat")
            .expect("output_vat control delta");
        assert_eq!(out_vat_delta.period_delta, tax.output_vat_total);

        let token = WorkspaceApiTokenService::create(ws_id, user_id, "buwiz-forms", vec!["tax:read".into()]).await?;
        Ok(token)
    })
    .await?;

    // Verify versioned API endpoint GET /api/v1/workspaces/rep-co/tax-summary with Bearer token
    let unauth = app
        .get("/api/v1/workspaces/rep-co/tax-summary?from=2026-02-01&to=2026-02-28")
        .await;
    unauth.assert_status(401);

    let authed = app
        .get("/api/v1/workspaces/rep-co/tax-summary?from=2026-02-01&to=2026-02-28")
        .header("authorization", format!("Bearer {}", api_token.plaintext_token))
        .await;
    authed.assert_status(200);
    let body: serde_json::Value = authed.json();
    assert_eq!(body["output_vat_total"], "1200.00000000");

    // Revoke token -> subsequent call returns 401
    let tok_id = api_token.token.id;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        WorkspaceApiTokenService::revoke(ws_id, tok_id).await?;
        Ok(())
    })
    .await?;

    let revoked_resp = app
        .get("/api/v1/workspaces/rep-co/tax-summary?from=2026-02-01&to=2026-02-28")
        .header("authorization", format!("Bearer {}", api_token.plaintext_token))
        .await;
    revoked_resp.assert_status(401);

    // Verify M5 frontend prop contracts on GET /w/rep-co and GET /w/rep-co/financials
    let owner = User::find_or_fail(user_id as u64).await?;
    let dash_resp = app.get("/w/rep-co").acting_as(&owner).await;
    dash_resp.assert_status(200);
    let dash_json = dash_resp.json();
    assert_eq!(dash_json["summary"]["cash_on_hand"], "19200.00000000");
    assert_eq!(dash_json["summary"]["draft_journal_count"], 0);

    let fin_resp = app
        .get("/w/rep-co/financials?tab=cash-flow&from=2026-02-01&to=2026-02-28")
        .acting_as(&owner)
        .await;
    fin_resp.assert_status(200);
    let fin_json = fin_resp.json();
    assert_eq!(fin_json["activeTab"], "cash-flow");
    assert_eq!(fin_json["profitLoss"]["net_income"], "8000.00000000");
    assert_eq!(fin_json["balanceSheet"]["total_assets"], "24200.00000000");
    assert_eq!(fin_json["cashFlow"]["beginning_cash"], "10000.00000000");
    assert_eq!(fin_json["cashFlow"]["ending_cash"], "19200.00000000");
    // Blocker 2 regression: Trial Balance on /financials is cumulative as_of `to` (includes Jan 10,000 bank deposit)
    let tb_rows = fin_json["trialBalance"]["rows"].as_array().expect("tb rows");
    let bank_tb = tb_rows
        .iter()
        .find(|r| r["code"] == "10200")
        .expect("bank row in cumulative trial balance");
    assert_eq!(bank_tb["net_balance"], "19200.00000000");

    // Blocker 3 regression: tax control accounts with only out-of-period lines still appear with zero delta
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let march_tax = TaxExportService::tax_summary(ws_id, dt("2026-03-01"), dt("2026-03-31")).await?;
        assert!(
            march_tax
                .control_account_deltas
                .iter()
                .any(|c| c.source_key == "output_vat" && c.period_delta == d("0")),
            "mapped tax control account with out-of-period lines must appear with zero delta"
        );
        Ok(())
    })
    .await?;

    // Cash flow subtype regression: plural COA subtypes + non-cash accumulated_depreciation
    assert_eq!(
        app::accounting::classify_cash_flow_section("asset", Some("fixed_assets")),
        app::accounting::CashFlowSection::Investing
    );
    assert_eq!(
        app::accounting::classify_cash_flow_section("asset", Some("accumulated_depreciation")),
        app::accounting::CashFlowSection::Operating
    );
    assert_eq!(
        app::accounting::classify_cash_flow_section("liability", Some("short_term_debt")),
        app::accounting::CashFlowSection::Financing
    );

    // Verify M6 Inertia page routes: GET /w/rep-co/reports/tax-summary and GET /w/rep-co/reference
    let tax_page_resp = app
        .get("/w/rep-co/reports/tax-summary?from=2026-02-01&to=2026-02-28")
        .acting_as(&owner)
        .await;
    tax_page_resp.assert_status(200);
    assert_eq!(tax_page_resp.json()["output_vat_total"], "1200.00000000");

    let tax_default_resp = app.get("/w/rep-co/reports/tax-summary").acting_as(&owner).await;
    tax_default_resp.assert_status(200);

    let ref_page_resp = app
        .get("/w/rep-co/reference?tab=exchange-rates")
        .acting_as(&owner)
        .await;
    ref_page_resp.assert_status(200);
    let ref_json = ref_page_resp.json();
    assert_eq!(ref_json["initialTab"], "exchange-rates");
    assert!(ref_json["parties"].is_array());
    assert!(ref_json["dimensions"].is_array());
    assert!(ref_json["exchangeRates"].is_array());

    // Confirm seeded revenue/other_income accounts never carry EWT ATCs (WC*/WI*)
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let bad_rev_atc: i64 = db::query!(
            "SELECT COUNT(*) FROM accounts
             WHERE workspace_id = {ws_id}
               AND account_type IN ('revenue', 'other_income')
               AND (default_atc_code LIKE 'WC%' OR default_atc_code LIKE 'WI%')"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        assert_eq!(bad_rev_atc, 0, "revenue accounts must never carry EWT ATC codes");
        Ok(())
    })
    .await?;

    Ok(())
}

#[laravel::test]
async fn realtime_reverb_post_commit_broadcasts_and_channel_revocation(_app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();
    let _q = queue::fake();
    let (user_id, ws_id) = setup_workspace("rt@example.com", "rt-co", CoaPreset::GeneralSmallBusiness).await?;

    // Member is authorized for private-workspaces.{ws_id}
    assert!(can_subscribe_workspace(user_id, ws_id).await?);

    // Rolled-back transaction must NOT broadcast
    let rollback_res: laravel::Result<()> =
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            let cash_id = account_id_by_number(ws_id, "10100").await?;
            let sales_id = account_id_by_number(ws_id, "40100").await?;
            JournalService::create_journal(
                ws_id,
                "PHP",
                user_id,
                CreateJournalInput {
                    entry_date: dt("2026-02-01"),
                    transaction_type: TransactionKind::Journal,
                    description: "Will rollback".into(),
                    reference: None,
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: vec![
                        JournalLineInput {
                            account_id: cash_id,
                            description: None,
                            debit: d("100"),
                            credit: d("0"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                        JournalLineInput {
                            account_id: sales_id,
                            description: None,
                            debit: d("0"),
                            credit: d("100"),
                            party_id: None,
                            tax_code_id: None,
                            dimension_id: None,
                        },
                    ],
                },
                true,
            )
            .await?;
            Err(laravel::Error::msg("intentional rollback"))
        })
        .await;
    assert!(rollback_res.is_err());
    broadcasts.assert_nothing_broadcasted();

    // Committed transaction DOES broadcast JournalPosted on private-workspaces.{ws_id}
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let cash_id = account_id_by_number(ws_id, "10100").await?;
        let sales_id = account_id_by_number(ws_id, "40100").await?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            user_id,
            CreateJournalInput {
                entry_date: dt("2026-02-01"),
                transaction_type: TransactionKind::Journal,
                description: "Committed post".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    JournalLineInput {
                        account_id: cash_id,
                        description: None,
                        debit: d("250"),
                        credit: d("0"),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    JournalLineInput {
                        account_id: sales_id,
                        description: None,
                        debit: d("0"),
                        credit: d("250"),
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
    .await?;

    let expected_channel = format!("private-workspaces.{ws_id}");
    broadcasts.assert_broadcasted_where::<JournalPosted>(|event| event.channels == [expected_channel.as_str()]);

    // Non-member is denied
    assert!(!can_subscribe_workspace(user_id + 9999, ws_id).await?);

    Ok(())
}

#[laravel::test]
async fn webhook_endpoint_patch_soft_delete_and_replay_contract(app: Application) -> laravel::Result<()> {
    let q = queue::fake();
    let (owner_id, ws_id) = setup_workspace(
        "wh-settings@example.com",
        "wh-settings",
        CoaPreset::GeneralSmallBusiness,
    )
    .await?;
    let owner = User::find_or_fail(owner_id as u64).await?;

    let accountant_id = create_test_user("wh-accountant@example.com").await?;
    add_workspace_member(ws_id, accountant_id, WorkspaceRole::Accountant).await?;
    let accountant = User::find_or_fail(accountant_id as u64).await?;
    let outsider_id = create_test_user("wh-outsider@example.com").await?;
    let outsider = User::find_or_fail(outsider_id as u64).await?;

    let create_one = app
        .post("/w/wh-settings/webhooks")
        .acting_as(&owner)
        .json(json!({
            "url": "https://example.com/books-one",
            "description": "primary",
            "events": ["journal.posted"]
        }))
        .await;
    create_one.assert_status(201);
    let endpoint_one = create_one.json()["endpoint"]["id"].as_str().unwrap().to_string();
    let endpoint_one_uuid = Uuid::parse_str(&endpoint_one).unwrap();

    let create_two = app
        .post("/w/wh-settings/webhooks")
        .acting_as(&owner)
        .json(json!({
            "url": "https://example.com/books-two",
            "description": "other parent",
            "events": ["journal.voided"]
        }))
        .await;
    create_two.assert_status(201);
    let endpoint_two = create_two.json()["endpoint"]["id"].as_str().unwrap().to_string();

    let endpoint_one_url = format!("/w/wh-settings/webhooks/{endpoint_one}");
    let pause = app
        .patch(endpoint_one_url.clone())
        .acting_as(&owner)
        .json(json!({ "is_active": false }))
        .await;
    pause.assert_status(200);
    assert_eq!(pause.json()["endpoint"]["is_active"], false);

    let resume = app
        .patch(endpoint_one_url.clone())
        .acting_as(&owner)
        .json(json!({ "is_active": true }))
        .await;
    resume.assert_status(200);
    assert_eq!(resume.json()["endpoint"]["is_active"], true);

    for payload in [
        json!({}),
        json!({ "is_active": "false" }),
        json!({ "is_active": false, "url": "https://evil.example.com" }),
    ] {
        let invalid = app
            .patch(endpoint_one_url.clone())
            .acting_as(&owner)
            .json(payload)
            .await;
        invalid.assert_status(422);
    }

    let accountant_patch = app
        .patch(endpoint_one_url.clone())
        .acting_as(&accountant)
        .json(json!({ "is_active": false }))
        .await;
    accountant_patch.assert_status(403);
    let outsider_patch = app
        .patch(endpoint_one_url.clone())
        .acting_as(&outsider)
        .json(json!({ "is_active": false }))
        .await;
    outsider_patch.assert_status(403);

    let (other_owner_id, _other_ws_id) = setup_workspace(
        "wh-other-owner@example.com",
        "wh-other",
        CoaPreset::GeneralSmallBusiness,
    )
    .await?;
    let other_owner = User::find_or_fail(other_owner_id as u64).await?;
    let cross_workspace_patch = app
        .patch(format!("/w/wh-other/webhooks/{endpoint_one}"))
        .acting_as(&other_owner)
        .json(json!({ "is_active": false }))
        .await;
    cross_workspace_patch.assert_status(404);

    let enqueued =
        WebhookService::enqueue_for_event(ws_id, "journal.posted", json!({ "entry_number": "JE-WH-1" })).await?;
    assert_eq!(enqueued, 1);
    q.assert_pushed_times::<DeliverWebhookJob>(1);

    let delivery_id = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let rows = WebhookService::list_deliveries(ws_id, Some(endpoint_one_uuid)).await?;
        assert_eq!(rows.len(), 1);
        Ok(rows[0].id)
    })
    .await?;

    let wrong_parent = app
        .post(format!(
            "/w/wh-settings/webhooks/{endpoint_two}/deliveries/{delivery_id}/replay"
        ))
        .acting_as(&owner)
        .json(json!({}))
        .await;
    wrong_parent.assert_status(404);
    q.assert_pushed_times::<DeliverWebhookJob>(1);

    let valid_replay = app
        .post(format!(
            "/w/wh-settings/webhooks/{endpoint_one}/deliveries/{delivery_id}/replay"
        ))
        .acting_as(&owner)
        .json(json!({}))
        .await;
    valid_replay.assert_status(200);
    q.assert_pushed_times::<DeliverWebhookJob>(2);

    let pause_again = app
        .patch(endpoint_one_url.clone())
        .acting_as(&owner)
        .json(json!({ "is_active": false }))
        .await;
    pause_again.assert_status(200);

    let inactive_replay = app
        .post(format!(
            "/w/wh-settings/webhooks/{endpoint_one}/deliveries/{delivery_id}/replay"
        ))
        .acting_as(&owner)
        .json(json!({}))
        .await;
    inactive_replay.assert_status(422);
    assert!(inactive_replay.text().contains("Webhook endpoint is inactive"));
    q.assert_pushed_times::<DeliverWebhookJob>(2);

    DeliverWebhookJob {
        workspace_id: ws_id,
        delivery_id,
    }
    .handle()
    .await?;
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let rows = WebhookService::list_deliveries(ws_id, Some(endpoint_one_uuid)).await?;
        assert_eq!(rows[0].status, "failed");
        assert_eq!(rows[0].last_error.as_deref(), Some("Webhook endpoint is inactive"));
        Ok(())
    })
    .await?;

    let reactivate = app
        .patch(endpoint_one_url.clone())
        .acting_as(&owner)
        .json(json!({ "is_active": true }))
        .await;
    reactivate.assert_status(200);

    let delete = app.delete(endpoint_one_url.clone()).acting_as(&owner).await;
    delete.assert_status(200);
    assert_eq!(delete.json()["endpoint"]["is_active"], false);
    assert!(delete.json()["endpoint"]["deleted_at"].is_string());

    let list_after_delete = app.get("/w/wh-settings/webhooks").acting_as(&owner).await;
    list_after_delete.assert_status(200);
    let list_json = list_after_delete.json();
    let endpoints = list_json["webhooks"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0]["id"].as_str().unwrap(), endpoint_two);

    let patch_deleted = app
        .patch(endpoint_one_url.clone())
        .acting_as(&owner)
        .json(json!({ "is_active": true }))
        .await;
    patch_deleted.assert_status(404);
    let delete_again = app.delete(endpoint_one_url.clone()).acting_as(&owner).await;
    delete_again.assert_status(404);

    let enqueued_after_delete =
        WebhookService::enqueue_for_event(ws_id, "journal.posted", json!({ "entry_number": "JE-WH-2" })).await?;
    assert_eq!(enqueued_after_delete, 0);
    q.assert_pushed_times::<DeliverWebhookJob>(2);

    let deleted_replay = app
        .post(format!(
            "/w/wh-settings/webhooks/{endpoint_one}/deliveries/{delivery_id}/replay"
        ))
        .acting_as(&owner)
        .json(json!({}))
        .await;
    deleted_replay.assert_status(422);
    assert!(deleted_replay.text().contains("Webhook endpoint is deleted"));
    q.assert_pushed_times::<DeliverWebhookJob>(2);

    let history = app
        .get(format!("/w/wh-settings/webhooks/{endpoint_one}/deliveries"))
        .acting_as(&owner)
        .await;
    history.assert_status(200);
    let history_json = history.json();
    let history_rows = history_json["deliveries"].as_array().unwrap();
    assert_eq!(history_rows.len(), 1);
    assert_eq!(history_rows[0]["id"].as_str().unwrap(), delivery_id.to_string());

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE webhook_deliveries
             SET status = 'pending', last_error = NULL, updated_at = now()
             WHERE id = {delivery_id} AND workspace_id = {ws_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    DeliverWebhookJob {
        workspace_id: ws_id,
        delivery_id,
    }
    .handle()
    .await?;
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        let rows = WebhookService::list_deliveries(ws_id, Some(endpoint_one_uuid)).await?;
        assert_eq!(rows[0].status, "failed");
        assert_eq!(rows[0].last_error.as_deref(), Some("Webhook endpoint is deleted"));
        Ok(())
    })
    .await?;

    q.assert_pushed_times::<DeliverWebhookJob>(2);
    Ok(())
}

#[laravel::test]
async fn webhooks_hmac_ssrf_secret_hygiene_outbound_delivery_and_inbound_dedup(
    app: Application,
) -> laravel::Result<()> {
    let _b = broadcast::fake();
    let q = queue::fake();

    // 1. HMAC-SHA256 signing & replay window verification
    let secret = "whsec_test_secret_123456";
    let body = r#"{"event":"journal.posted"}"#;
    let now = 1_770_000_000i64;
    let sig = sign_payload(secret, now, body);
    assert!(verify_signature(secret, &sig, body, now + 60, DEFAULT_REPLAY_WINDOW_SECS).is_ok());
    assert!(
        verify_signature(
            secret,
            &sig,
            r#"{"event":"tampered"}"#,
            now + 10,
            DEFAULT_REPLAY_WINDOW_SECS
        )
        .is_err()
    );
    assert!(verify_signature(secret, &sig, body, now + 400, DEFAULT_REPLAY_WINDOW_SECS).is_err());

    // 2. SSRF URL & IP blocking
    assert!(validate_webhook_url("http://hooks.example.com/events", false).is_err());
    assert!(validate_webhook_url("https://localhost/events", false).is_err());
    assert!(validate_webhook_url("https://127.0.0.1/events", false).is_err());
    assert!(validate_webhook_url("https://169.254.169.254/latest/meta-data", false).is_err());
    assert!(validate_webhook_url("https://10.0.0.1/hook", false).is_err());
    assert!(validate_webhook_url("https://[::1]/hook", false).is_err());
    assert!(is_blocked_ip("192.168.1.5".parse::<IpAddr>().unwrap()));
    assert!(is_blocked_ip("172.16.0.1".parse::<IpAddr>().unwrap()));
    assert!(is_blocked_ip("fc00::1".parse::<IpAddr>().unwrap()));
    assert!(!is_blocked_ip("93.184.216.34".parse::<IpAddr>().unwrap()));
    assert!(validate_webhook_url("https://hooks.example.com/books", false).is_ok());

    let (user_id, ws_id) = setup_workspace("wh@example.com", "wh-co", CoaPreset::GeneralSmallBusiness).await?;

    // 3. Create endpoint via HTTP, verify secret hygiene (returned once on POST, omitted on GET)
    let owner = User::find_or_fail(user_id as u64).await?;
    let create_resp = app
        .post("/w/wh-co/webhooks")
        .acting_as(&owner)
        .json(json!({
            "url": "https://example.com/books",
            "description": "buwiz-forms",
            "events": ["journal.posted"]
        }))
        .await;
    create_resp.assert_status(201);
    let created_json: serde_json::Value = create_resp.json();
    let signing_secret = created_json["signing_secret"].as_str().expect("plaintext secret once");
    assert!(signing_secret.starts_with("whsec_"));

    let list_resp = app.get("/w/wh-co/webhooks").acting_as(&owner).await;
    list_resp.assert_status(200);
    let list_text = serde_json::to_string(&list_resp.json())?;
    assert!(
        !list_text.contains(signing_secret),
        "signing secret must never leak on GET"
    );
    assert!(list_text.contains("\"secret_set\":true"));

    // 4. Enqueue delivery & execute DeliverWebhookJob directly with faked HTTP client
    let deliveries_enqueued =
        WebhookService::enqueue_for_event(ws_id, "journal.posted", json!({ "entry_number": "JE-0001" })).await?;
    assert_eq!(deliveries_enqueued, 1);
    q.assert_pushed::<DeliverWebhookJob>();

    let delivery_id = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let list = WebhookService::list_deliveries(ws_id, None).await?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, "pending");
        Ok(list[0].id)
    })
    .await?;

    let http_fake = client::fake().with("https://example.com/*", "ok");
    DeliverWebhookJob {
        workspace_id: ws_id,
        delivery_id,
    }
    .handle()
    .await?;

    http_fake.assert_sent(|req| {
        req.url() == "https://example.com/books"
            && req.header("x-books-event") == Some("journal.posted")
            && req.header("x-books-signature").is_some()
    });

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let list = WebhookService::list_deliveries(ws_id, None).await?;
        assert_eq!(list[0].status, "delivered");
        assert_eq!(list[0].last_http_status, Some(200));
        Ok(())
    })
    .await?;

    // 5. Inbound verified webhook gateway + deduplication (202 Accepted)
    // SAFETY: test sets an isolated env var for inbound webhook signature verification
    unsafe {
        std::env::set_var("BOOKS_INBOUND_WEBHOOK_SECRET", "inbound_secret_xyz");
    }
    let inbound_payload = json!({
        "event_id": "evt_ext_001",
        "event_type": "tax.filed",
        "workspace_id": ws_id,
        "data": { "form": "2550Q" }
    });
    let canonical = serde_json::to_string(&inbound_payload)?;
    let inbound_sig = sign_payload("inbound_secret_xyz", Timestamp::now().as_second(), &canonical);

    // Missing signature -> 401
    let bad_inbound = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .json(inbound_payload.clone())
        .await;
    bad_inbound.assert_status(401);

    // Valid signature -> 202, deduplicated: false
    let ok_inbound = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .header("x-books-signature", inbound_sig.clone())
        .json(inbound_payload.clone())
        .await;
    ok_inbound.assert_status(202);
    assert_eq!(ok_inbound.json()["deduplicated"], false);

    // Duplicate delivery -> 202, deduplicated: true
    let dup_inbound = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .header("x-books-signature", inbound_sig)
        .json(inbound_payload)
        .await;
    dup_inbound.assert_status(202);
    assert_eq!(dup_inbound.json()["deduplicated"], true);

    // Blocker 1 regression: raw body with non-alphabetical keys and whitespace must pass HMAC verification
    let raw_non_canonical = format!(
        "{{\n  \"workspace_id\": \"{ws_id}\",\n  \"data\": {{ \"z\": 1, \"a\": 2 }},\n  \"event_type\": \"tax.filed\",\n  \"event_id\": \"evt_raw_order_001\"\n}}"
    );
    let raw_sig = sign_payload("inbound_secret_xyz", Timestamp::now().as_second(), &raw_non_canonical);
    let raw_ok = app
        .post("/api/webhooks/inbound/buwiz-forms")
        .header("content-type", "application/json")
        .header("x-books-signature", raw_sig)
        .body(raw_non_canonical)
        .await;
    raw_ok.assert_status(202);
    assert_eq!(raw_ok.json()["deduplicated"], false);

    // Also test CreateWebhookEndpointInput SSRF directly at service level
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let bad_ep = WebhookService::create_endpoint(
            ws_id,
            CreateWebhookEndpointInput {
                url: "https://127.0.0.1:8080/hook".into(),
                description: None,
                events: vec!["journal.posted".into()],
            },
        )
        .await;
        assert!(bad_ep.is_err());
        Ok(())
    })
    .await?;

    Ok(())
}
