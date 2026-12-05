use std::str::FromStr;

use laravel::testing::prelude::*;

use app::accounting::{
    AccountService, AmendJournalInput, CategoryMappingService, CoaPreset, CreateAccountInput, CreateJournalInput,
    ExchangeRateService, JournalService, PeriodCloseService, PostedLineMetadataUpdate, SugarLine, TransactionKind,
    UpdateAccountInput, UpdateDraftInput, UpdatePostedMetadataInput, apply_coa_preset, parse_strict_decimal,
};
use app::models::WorkspaceRole;
use app::tenancy::{with_admin_context, with_workspace_context};
use laravel::db;
use laravel::hash;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};

async fn create_test_user(name: &str, email: &str) -> laravel::Result<i64> {
    let pw = hash::make("password123").await?;
    let id: i64 = db::query!(
        "INSERT INTO users (name, email, email_verified_at, password, created_at, updated_at)
         VALUES ({name}, {email}, now(), {pw}, now(), now())
         RETURNING id"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("failed to insert user"))?;
    Ok(id)
}

async fn setup_workspace_with_owner(slug: &str, currency: &str, owner_id: i64) -> laravel::Result<Uuid> {
    let ws_id = str::uuid();
    let member_id = str::uuid();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
             VALUES ({ws_id}, 'Ledger Test Co', {slug}, {currency}, 'Asia/Manila', {owner_id})"
        )
        .insert()
        .await?;

        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {owner_id}, 'owner')"
        )
        .insert()
        .await?;

        apply_coa_preset(ws_id, currency, CoaPreset::PhilippinesSmb).await?;
        Ok(())
    })
    .await?;
    Ok(ws_id)
}

async fn account_by_number(ws_id: Uuid, number: &str) -> laravel::Result<Uuid> {
    with_admin_context(async move || {
        db::query!("SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_number = {number}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg(format!("account {number} missing")))
    })
    .await
}

#[laravel::test]
async fn journal_lifecycle_sugar_builders_multicurrency_rounding_and_idempotency(
    _app: Application,
) -> laravel::Result<()> {
    // Strict decimal parsing rejects scientific notation, NaN, and garbage
    assert!(parse_strict_decimal("1e5").is_err());
    assert!(parse_strict_decimal("1E-2").is_err());
    assert!(parse_strict_decimal("NaN").is_err());
    assert!(parse_strict_decimal("abc").is_err());
    assert_eq!(parse_strict_decimal("1234.56")?, Decimal::from_str("1234.56").unwrap());

    let owner_id = create_test_user("Owner", "owner@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-lifecycle", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let rev_id = account_by_number(ws_id, "40100").await?;
    let exp_id = account_by_number(ws_id, "60100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");

    // 1. Multi-currency 3-way split with non-terminating rate (USD -> PHP @ 58.33333333)
    //    Largest-remainder residual allocation guarantees exact functional balance.
    let fx_posted = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        ExchangeRateService::upsert_rate(
            ws_id,
            "USD",
            "PHP",
            Decimal::from_str("58.33333333").unwrap(),
            entry_date,
            "manual",
        )
        .await?;

        let lines = JournalService::build_pay_in_lines(
            bank_id,
            vec![
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.33").unwrap(),
                    description: Some("Part 1".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.33").unwrap(),
                    description: Some("Part 2".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.34").unwrap(),
                    description: Some("Part 3".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
            ],
            None,
        )?;

        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date,
                transaction_type: TransactionKind::PayIn,
                description: "USD 3-way split sale".into(),
                reference: Some("INV-FX-1".into()),
                currency_code: "USD".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: Some("idem-fx-001".into()),
                lines,
            },
            true,
        )
        .await
    })
    .await?;

    assert_eq!(fx_posted.header.status, "posted");
    assert_eq!(fx_posted.lines.len(), 4);
    let mut sum_d = Decimal::from(0_i64);
    let mut sum_c = Decimal::from(0_i64);
    for l in &fx_posted.lines {
        sum_d = (&sum_d + &l.debit).round(8);
        sum_c = (&sum_c + &l.credit).round(8);
    }
    assert_eq!(sum_d, sum_c, "Functional debits and credits must match exactly");
    assert_eq!(sum_d, Decimal::from_str("5833.33333300").unwrap());

    // 2. Idempotency replay returns identical journal; conflicting payload fails
    let replayed = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let lines = JournalService::build_pay_in_lines(
            bank_id,
            vec![
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.33").unwrap(),
                    description: Some("Part 1".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.33").unwrap(),
                    description: Some("Part 2".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
                SugarLine {
                    account_id: rev_id,
                    amount: Decimal::from_str("33.34").unwrap(),
                    description: Some("Part 3".into()),
                    tax_code_id: None,
                    dimension_id: None,
                },
            ],
            None,
        )?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date,
                transaction_type: TransactionKind::PayIn,
                description: "USD 3-way split sale".into(),
                reference: Some("INV-FX-1".into()),
                currency_code: "USD".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: Some("idem-fx-001".into()),
                lines,
            },
            true,
        )
        .await
    })
    .await?;
    assert_eq!(replayed.header.id, fx_posted.header.id);

    let conflict = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let lines = JournalService::build_transfer_lines(bank_id, cash_id, Decimal::from(500_i64), None, None)?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date,
                transaction_type: TransactionKind::Transfer,
                description: "Different payload".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: Some("idem-fx-001".into()),
                lines,
            },
            true,
        )
        .await
    })
    .await;
    assert!(
        conflict.is_err(),
        "Reusing idempotency key with different payload must fail"
    );

    // 3. Inline metadata edit on posted pay_in cascades dimension_id across all sibling lines,
    //    while transfer rejects non-asset/liability accounts.
    let dim_id = str::uuid();
    let updated_meta = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        db::query!(
            "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
             VALUES ({dim_id}, {ws_id}, 'department', 'SALES', 'Sales')"
        )
        .insert()
        .await?;

        JournalService::update_posted_metadata(
            ws_id,
            owner_id,
            fx_posted.header.id,
            UpdatePostedMetadataInput {
                reference: Some("INV-FX-1-UPDATED".into()),
                line_updates: vec![PostedLineMetadataUpdate {
                    line_id: fx_posted.lines[0].id,
                    description: Some("Updated deposit note".into()),
                    dimension_id: Some(dim_id),
                }],
            },
        )
        .await
    })
    .await?;

    assert_eq!(updated_meta.header.reference.as_deref(), Some("INV-FX-1-UPDATED"));
    assert!(
        updated_meta.lines.iter().all(|l| l.dimension_id == Some(dim_id)),
        "pay_in inline dimension update must cascade to all sibling lines"
    );

    // Transfer to an expense account must be rejected
    let bad_transfer = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let lines = JournalService::build_transfer_lines(bank_id, exp_id, Decimal::from(100_i64), None, None)?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date,
                transaction_type: TransactionKind::Transfer,
                description: "Invalid transfer".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines,
            },
            false,
        )
        .await
    })
    .await;
    assert!(bad_transfer.is_err(), "Transfer to expense account must be rejected");

    Ok(())
}

#[laravel::test]
async fn amend_by_reversal_period_close_and_finalized_reconciliation_guards(_app: Application) -> laravel::Result<()> {
    let owner_id = create_test_user("Owner2", "owner2@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-amend-period", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let rev_id = account_by_number(ws_id, "40100").await?;
    let exp_id = account_by_number(ws_id, "60100").await?;

    let nov_10 = Date::new(2026, 11, 10).expect("valid");
    let nov_30 = Date::new(2026, 11, 30).expect("valid");
    let dec_05 = Date::new(2026, 12, 5).expect("valid");

    // 1. Create & post a journal on Dec 5, then amend-by-reversal with a replacement
    let orig = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let lines = JournalService::build_pay_out_lines(
            bank_id,
            vec![SugarLine {
                account_id: exp_id,
                amount: Decimal::from(1000_i64),
                description: Some("Rent".into()),
                tax_code_id: None,
                dimension_id: None,
            }],
            None,
        )?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: dec_05,
                transaction_type: TransactionKind::PayOut,
                description: "Office Rent".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines,
            },
            true,
        )
        .await
    })
    .await?;

    let amended = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let replacement_lines = JournalService::build_pay_out_lines(
            bank_id,
            vec![SugarLine {
                account_id: exp_id,
                amount: Decimal::from(1200_i64),
                description: Some("Corrected Rent".into()),
                tax_code_id: None,
                dimension_id: None,
            }],
            None,
        )?;
        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            orig.header.id,
            AmendJournalInput {
                amendment_date: dec_05,
                reason: "Wrong rent amount".into(),
                replacement: Some(CreateJournalInput {
                    entry_date: dec_05,
                    transaction_type: TransactionKind::PayOut,
                    description: "Office Rent (Corrected)".into(),
                    reference: None,
                    currency_code: "PHP".into(),
                    exchange_rate: None,
                    party_id: None,
                    idempotency_key: None,
                    lines: replacement_lines,
                }),
            },
        )
        .await
    })
    .await?;

    assert_eq!(amended.reversal.header.reverses_journal_id, Some(orig.header.id));
    assert_eq!(amended.reversal.header.status, "posted");
    let rep = amended.replacement.expect("replacement should be created");
    assert_eq!(rep.header.replaces_journal_id, Some(orig.header.id));
    assert_eq!(rep.header.status, "posted");

    // Double-reversal must be rejected
    let double_rev = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            orig.header.id,
            AmendJournalInput {
                amendment_date: dec_05,
                reason: "Duplicate".into(),
                replacement: None,
            },
        )
        .await
    })
    .await;
    assert!(double_rev.is_err(), "Double-reversal must be rejected");

    // 2. Draft dated Nov 10 + period close through Nov 30 blocks moving draft OUT of closed period
    let nov_draft = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Bookkeeper, async move |_ctx| {
        let lines = JournalService::build_pay_in_lines(
            bank_id,
            vec![SugarLine {
                account_id: rev_id,
                amount: Decimal::from(500_i64),
                description: None,
                tax_code_id: None,
                dimension_id: None,
            }],
            None,
        )?;
        JournalService::create_journal(
            ws_id,
            "PHP",
            owner_id,
            CreateJournalInput {
                entry_date: nov_10,
                transaction_type: TransactionKind::PayIn,
                description: "Nov Draft".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines,
            },
            false,
        )
        .await
    })
    .await?;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        PeriodCloseService::close_period(ws_id, nov_30, owner_id).await
    })
    .await?;

    // Moving Nov 10 draft to Dec 5 must be rejected (old_date is inside closed period)
    let move_out = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Bookkeeper, async move |_ctx| {
        let lines = JournalService::build_pay_in_lines(
            bank_id,
            vec![SugarLine {
                account_id: rev_id,
                amount: Decimal::from(500_i64),
                description: None,
                tax_code_id: None,
                dimension_id: None,
            }],
            None,
        )?;
        JournalService::update_draft(
            ws_id,
            "PHP",
            owner_id,
            nov_draft.header.id,
            UpdateDraftInput {
                entry_date: dec_05,
                description: "Moved out of closed period".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                lines,
            },
        )
        .await
    })
    .await;
    assert!(move_out.is_err(), "Moving a draft out of a closed period must fail");

    // Reopening period restores access and logs activity
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        PeriodCloseService::reopen_period(ws_id, None, "Late November invoice", owner_id).await
    })
    .await?;

    let posted_nov = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::post_draft(ws_id, owner_id, nov_draft.header.id).await
    })
    .await?;
    assert_eq!(posted_nov.header.status, "posted");

    // 3. Clearing a posted journal line in a finalized reconciliation blocks voiding & amending
    let bank_line_id = posted_nov
        .lines
        .iter()
        .find(|l| l.account_id == bank_id)
        .expect("bank line")
        .id;

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        let fin_id = str::uuid();
        let recon_id = str::uuid();
        let stmt_id = str::uuid();
        let match_id = str::uuid();
        let amt = Decimal::from(500_i64);

        db::query!(
            "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
             VALUES ({fin_id}, {ws_id}, {bank_id}, 'Main Bank', 'bank', 'PHP')"
        )
        .insert()
        .await?;

        db::query!(
            "INSERT INTO reconciliations (
                 id, workspace_id, financial_account_id, statement_start_date, statement_end_date,
                 statement_ending_balance, status, completed_at, completed_by
             )
             VALUES ({recon_id}, {ws_id}, {fin_id}, {nov_10}, {nov_30}, {amt}, 'completed', now(), {owner_id})"
        )
        .insert()
        .await?;

        db::query!(
            "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount)
             VALUES ({stmt_id}, {ws_id}, {recon_id}, {nov_10}, 'Deposit', {amt})"
        )
        .insert()
        .await?;

        db::query!(
            "INSERT INTO reconciliation_matches (
                 id, workspace_id, reconciliation_id, statement_line_id, journal_line_id, matched_amount, matched_by
             )
             VALUES ({match_id}, {ws_id}, {recon_id}, {stmt_id}, {bank_line_id}, {amt}, {owner_id})"
        )
        .insert()
        .await?;

        Ok(())
    })
    .await?;

    let void_cleared = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::void_journal(ws_id, owner_id, posted_nov.header.id).await
    })
    .await;
    assert!(
        void_cleared.is_err(),
        "Voiding a journal cleared in a finalized reconciliation must fail"
    );

    let amend_cleared = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            posted_nov.header.id,
            AmendJournalInput {
                amendment_date: dec_05,
                reason: "Attempt on reconciled journal".into(),
                replacement: None,
            },
        )
        .await
    })
    .await;
    assert!(
        amend_cleared.is_err(),
        "Amending a journal cleared in a finalized reconciliation must fail"
    );

    Ok(())
}

#[laravel::test]
async fn coa_hierarchy_category_mapping_guards_and_http_rbac(app: Application) -> laravel::Result<()> {
    // 1. Register Owner and create workspace via HTTP
    let reg_owner = app
        .post("/auth/register")
        .json(json!({
            "name": "Owner HTTP",
            "email": "owner-http@phase2.test",
            "password": "password123"
        }))
        .await;
    reg_owner.assert_status(201);

    let ws_resp = app
        .post("/workspaces")
        .with_cookies_from(&reg_owner)
        .json(json!({
            "name": "Phase2 HTTP Co",
            "slug": "phase2-http",
            "functional_currency": "PHP"
        }))
        .await;
    ws_resp.assert_status(201);
    let ws_body: Value = ws_resp.json();
    let ws_id = Uuid::parse_str(ws_body["workspace"]["id"].as_str().unwrap()).unwrap();

    // Create Bookkeeper & Accountant members
    let bk_reg = app
        .post("/auth/register")
        .json(json!({
            "name": "Bookkeeper HTTP",
            "email": "bookkeeper-http@phase2.test",
            "password": "password123"
        }))
        .await;
    bk_reg.assert_status(201);
    let bk_id = bk_reg.json()["user"]["id"].as_i64().unwrap();

    let acct_reg = app
        .post("/auth/register")
        .json(json!({
            "name": "Accountant HTTP",
            "email": "accountant-http@phase2.test",
            "password": "password123"
        }))
        .await;
    acct_reg.assert_status(201);
    let acct_id = acct_reg.json()["user"]["id"].as_i64().unwrap();

    with_admin_context(async move || {
        let m1 = str::uuid();
        let m2 = str::uuid();
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({m1}, {ws_id}, {bk_id}, 'bookkeeper'), ({m2}, {ws_id}, {acct_id}, 'accountant')"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let bank_id = account_by_number(ws_id, "10200").await?;
    let rev_id = account_by_number(ws_id, "40100").await?;

    // 2. Bookkeeper can draft (201), CANNOT post (403), CANNOT close period (403)
    let draft_resp = app
        .post("/w/phase2-http/transactions")
        .with_cookies_from(&bk_reg)
        .json(json!({
            "entry_date": "2026-12-05",
            "transaction_type": "journal",
            "description": "Bookkeeper draft",
            "lines": [
                { "account_id": bank_id, "debit": "500.00" },
                { "account_id": rev_id, "credit": "500.00" }
            ]
        }))
        .await;
    draft_resp.assert_status(201);
    let draft_id = draft_resp.json()["transaction"]["header"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let bk_post = app
        .post(format!("/w/phase2-http/transactions/{draft_id}/post"))
        .with_cookies_from(&bk_reg)
        .await;
    bk_post.assert_status(403);

    let bk_close = app
        .post("/w/phase2-http/periods/close")
        .with_cookies_from(&bk_reg)
        .json(json!({ "closed_through": "2026-11-30" }))
        .await;
    bk_close.assert_status(403);

    // 3. Accountant can post (200) and close period (200), but CANNOT reopen period (403, owner-only)
    let acct_post = app
        .post(format!("/w/phase2-http/transactions/{draft_id}/post"))
        .with_cookies_from(&acct_reg)
        .await;
    acct_post.assert_status(200);
    assert_eq!(acct_post.json()["transaction"]["header"]["status"], "posted");

    let acct_close = app
        .post("/w/phase2-http/periods/close")
        .with_cookies_from(&acct_reg)
        .json(json!({ "closed_through": "2026-11-30" }))
        .await;
    acct_close.assert_status(200);

    let acct_reopen = app
        .post("/w/phase2-http/periods/reopen")
        .with_cookies_from(&acct_reg)
        .json(json!({ "reason": "Accountant attempting reopen" }))
        .await;
    acct_reopen.assert_status(403);

    // Owner CAN reopen period (200)
    let owner_reopen = app
        .post("/w/phase2-http/periods/reopen")
        .with_cookies_from(&reg_owner)
        .json(json!({ "reason": "Owner approved adjustment" }))
        .await;
    owner_reopen.assert_status(200);

    // 4. COA hierarchy & category mapping guards
    with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        // Mismatched parent account_type rejected
        let bad_child = AccountService::create(
            ws_id,
            "PHP",
            CreateAccountInput {
                parent_id: Some(bank_id),
                account_number: "49999".into(),
                name: "Bad Revenue Under Asset".into(),
                account_type: "revenue".into(),
                subtype: None,
                currency_code: None,
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            },
        )
        .await;
        assert!(
            bad_child.is_err(),
            "Child account with different account_type must fail"
        );

        // Valid child + cycle detection
        let child = AccountService::create(
            ws_id,
            "PHP",
            CreateAccountInput {
                parent_id: Some(bank_id),
                account_number: "10210".into(),
                name: "BPI Payroll Sub-Account".into(),
                account_type: "asset".into(),
                subtype: Some("bank".into()),
                currency_code: None,
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            },
        )
        .await?;

        let cycle = AccountService::update(
            ws_id,
            bank_id,
            UpdateAccountInput {
                parent_id: Some(child.id),
                name: "Cash in Bank".into(),
                subtype: Some("bank".into()),
                description: None,
                bir_income_category: None,
                vat_classification: None,
                is_vat_exempt: false,
                default_atc_code: None,
            },
        )
        .await;
        assert!(cycle.is_err(), "Hierarchy cycle must be rejected");

        // Deactivating a mapped account must fail with an actionable error naming the mapping key
        let deact = AccountService::deactivate(ws_id, bank_id).await;
        let err_msg = deact.expect_err("Deactivating mapped account must fail").to_string();
        assert!(
            err_msg.contains("core.default_bank"),
            "Error must name the blocking mapping key, got: {err_msg}"
        );

        // Repointing a mapping to an account of the wrong type must fail
        let mappings = CategoryMappingService::list(ws_id).await?;
        let bank_mapping = mappings
            .iter()
            .find(|m| m.mapping_type == "core" && m.source_key == "default_bank")
            .expect("core.default_bank mapping");
        let wrong_type = CategoryMappingService::update_mapping(ws_id, bank_mapping.id, rev_id, None).await;
        assert!(
            wrong_type.is_err(),
            "Mapping core.default_bank to a revenue account must be rejected"
        );

        Ok(())
    })
    .await?;

    Ok(())
}

#[test]
fn zero_float_math_in_accounting_module() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/accounting");
    for entry in std::fs::read_dir(&dir).expect("read src/accounting") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let content = std::fs::read_to_string(&path).expect("read source file");
        assert!(
            !content.contains("f32") && !content.contains("f64"),
            "Float type found in {}",
            path.display()
        );
    }
}
