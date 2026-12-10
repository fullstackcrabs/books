use laravel::testing::prelude::*;

use std::str::FromStr;

use app::accounting::{
    CategoryResolver, CoaPreset, ExchangeRateService, Money, apply_coa_preset, seed_ph_bir_tax_codes,
};
use app::seeders::seed_demo_workspaces;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;

async fn setup_workspace(slug: &str, currency: &str) -> laravel::Result<Uuid> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Accounting Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted accounting user id");
    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Accounting Test Co', {slug}, {currency}, 'Asia/Manila', {user_id})"
    )
    .insert()
    .await?;
    apply_coa_preset(ws_id, currency, CoaPreset::PhilippinesSmb).await?;
    seed_ph_bir_tax_codes(ws_id).await?;
    Ok(ws_id)
}

async fn account_id_by_number(workspace_id: Uuid, number: &str) -> laravel::Result<Uuid> {
    db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = {number}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg(format!("missing account {number}")))
}

#[laravel::test]
async fn coa_preset_and_demo_seeder_are_idempotent_and_category_resolver_is_strict(
    app: Application,
) -> laravel::Result<()> {
    let ws_id = setup_workspace("coa-idempotent", "PHP").await?;

    let first_accounts: i64 = db::query!("SELECT COUNT(*) FROM accounts WHERE workspace_id = {ws_id}")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
    let first_tax_codes: i64 = db::query!("SELECT COUNT(*) FROM tax_codes WHERE workspace_id = {ws_id}")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);

    // Re-applying COA preset & tax codes must not duplicate rows
    apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    seed_ph_bir_tax_codes(ws_id).await?;

    let second_accounts: i64 = db::query!("SELECT COUNT(*) FROM accounts WHERE workspace_id = {ws_id}")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
    let second_tax_codes: i64 = db::query!("SELECT COUNT(*) FROM tax_codes WHERE workspace_id = {ws_id}")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);

    assert_eq!(first_accounts, second_accounts);
    assert_eq!(first_tax_codes, second_tax_codes);
    assert!(first_accounts >= 21);
    assert!(first_tax_codes >= 9);

    // CategoryResolver resolves FX gain/loss strictly via category_mappings
    let fx_gain = CategoryResolver::resolve_fx_gain(ws_id).await?;
    let fx_loss = CategoryResolver::resolve_fx_loss(ws_id).await?;
    assert_eq!(fx_gain.account_number, "70100");
    assert_eq!(fx_loss.account_number, "80100");

    // CategoryResolver rejects incompatible account types (e.g., AR mapped to expense)
    let wrong_type = CategoryResolver::resolve(ws_id, "core", "accounts_receivable", &["expense"]).await;
    assert!(wrong_type.is_err());

    // CategoryResolver fails loudly for unmapped keys
    let unmapped = CategoryResolver::resolve(ws_id, "core", "nonexistent_key", &["expense"]).await;
    assert!(unmapped.is_err());

    // Demo seeder is idempotent and seeds both PHP and USD workspaces (even after 24h operation_idempotency
    // expiry or when upgrading preexisting statement lines whose bbox/page coordinates were NULL)
    seed_demo_workspaces().await?;
    seed_demo_workspaces().await?;
    db::query!("DELETE FROM operation_idempotency").delete().await?;
    db::query!("UPDATE statement_lines SET bbox = NULL, page = NULL")
        .update()
        .await?;
    seed_demo_workspaces().await?;

    let demo_ws_count: i64 =
        db::query!("SELECT COUNT(*) FROM workspaces WHERE slug IN ('manila-trading', 'pacific-digital')")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
    assert_eq!(demo_ws_count, 2);

    // Verify enriched demo data for both workspaces (posted entries, draft, linked accounts,
    // finalized + in-progress reconciliations, closed October period, and non-zero PH VAT/EWT)
    for (slug, expected_posted, expected_pages) in
        [("manila-trading", 43_i64, 6_i64), ("pacific-digital", 9_i64, 4_i64)]
    {
        let ws_id: Uuid = db::query!("SELECT id FROM workspaces WHERE slug = {slug}")
            .scalar()
            .await?
            .expect("demo workspace exists");
        let closed_through: Option<Date> = db::query!("SELECT books_closed_through FROM workspaces WHERE id = {ws_id}")
            .scalar()
            .await?
            .flatten();
        assert_eq!(closed_through, Some(Date::new(2026, 10, 31).expect("valid date")));

        let posted_count: i64 =
            db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id} AND status = 'posted'")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        assert_eq!(posted_count, expected_posted, "posted count for {slug}");

        let draft_count: i64 =
            db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id} AND status = 'draft'")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        assert_eq!(draft_count, 1, "draft count for {slug}");

        let fa_count: i64 = db::query!("SELECT COUNT(*) FROM financial_accounts WHERE workspace_id = {ws_id}")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
        assert_eq!(fa_count, 2, "financial account count for {slug}");

        let finalized_recs: i64 =
            db::query!("SELECT COUNT(*) FROM reconciliations WHERE workspace_id = {ws_id} AND status = 'completed'")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        let in_progress_recs: i64 =
            db::query!("SELECT COUNT(*) FROM reconciliations WHERE workspace_id = {ws_id} AND status = 'in_progress'")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        assert_eq!(finalized_recs, 1, "finalized rec count for {slug}");
        assert_eq!(in_progress_recs, 1, "in_progress rec count for {slug}");

        // Every seeded reconciliation has rendered SVG pages (4 pages for Manila Nov, 2 for others)
        // and every statement line has a valid bbox + page
        let page_count: i64 =
            db::query!("SELECT COUNT(*) FROM reconciliation_statement_pages WHERE workspace_id = {ws_id}")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
        assert_eq!(page_count, expected_pages, "expected statement pages for {slug}");

        let missing_bbox_count: i64 = db::query!(
            "SELECT COUNT(*) FROM statement_lines
             WHERE workspace_id = {ws_id} AND (bbox IS NULL OR page IS NULL)"
        )
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
        assert_eq!(
            missing_bbox_count, 0,
            "all statement lines must have bbox & page for {slug}"
        );
    }

    let ph_ws_id: Uuid = db::query!("SELECT id FROM workspaces WHERE slug = 'manila-trading'")
        .scalar()
        .await?
        .expect("manila-trading exists");
    let tax = app::accounting::TaxExportService::tax_summary(
        ph_ws_id,
        Date::new(2026, 12, 1).expect("valid date"),
        Date::new(2026, 12, 6).expect("valid date"),
    )
    .await?;
    assert!(tax.output_vat_total > Decimal::from(0_i64));
    assert!(tax.input_vat_total > Decimal::from(0_i64));
    assert!(tax.ewt_payable_total > Decimal::from(0_i64));
    assert!(!tax.tax_code_aggregates.is_empty());

    // Verify workspace-scoped statement viewer props and page/document endpoints
    let demo_user_id: i64 = db::query!("SELECT id FROM users WHERE email = 'demo@books.local'")
        .scalar()
        .await?
        .expect("demo user exists");
    let demo_user = app::models::User::find(demo_user_id).await?.expect("demo user model");
    let rec_id: Uuid = db::query!(
        "SELECT id FROM reconciliations WHERE workspace_id = {ph_ws_id} ORDER BY statement_start_date ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("seeded reconciliation exists");

    let rec_json = app
        .get(format!("/w/manila-trading/reconciliations/{rec_id}"))
        .acting_as(&demo_user)
        .header("accept", "application/json")
        .await;
    assert_eq!(rec_json.status(), 200);
    let body = rec_json.json();
    assert_eq!(body["statement_page_count"], 2);
    assert!(
        body["statement_preview_image_url"]
            .as_str()
            .unwrap_or_default()
            .starts_with(&format!(
                "/w/manila-trading/reconciliations/{rec_id}/statement-pages/0?v="
            ))
    );
    assert_eq!(body["statement_page_image_urls"].as_array().map(Vec::len), Some(2));
    assert!(
        body["statement_document_url"]
            .as_str()
            .unwrap_or_default()
            .starts_with(&format!(
                "/w/manila-trading/reconciliations/{rec_id}/statement-document?v="
            ))
    );
    assert_eq!(body["statement_line_bounding_boxes"].as_array().map(Vec::len), Some(5));

    let page0 = app
        .get(format!("/w/manila-trading/reconciliations/{rec_id}/statement-pages/0"))
        .acting_as(&demo_user)
        .await;
    assert_eq!(page0.status(), 200);
    assert_eq!(page0.header("cache-control"), Some("private, no-store"));
    assert!(page0.text().contains("<svg"));

    let doc = app
        .get(format!("/w/manila-trading/reconciliations/{rec_id}/statement-document"))
        .acting_as(&demo_user)
        .await;
    assert_eq!(doc.status(), 200);
    assert_eq!(doc.header("cache-control"), Some("private, no-store"));
    assert!(doc.text().contains("statement-pages/1"));

    // Verify Manila Trading's November 4-page / 22-line bank statement covers pages 0..=3
    let nov_rec_id: Uuid = db::query!(
        "SELECT id FROM reconciliations WHERE workspace_id = {ph_ws_id} ORDER BY statement_start_date DESC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("seeded November reconciliation exists");
    let nov_json = app
        .get(format!("/w/manila-trading/reconciliations/{nov_rec_id}"))
        .acting_as(&demo_user)
        .header("accept", "application/json")
        .await;
    assert_eq!(nov_json.status(), 200);
    let nov_body = nov_json.json();
    assert_eq!(nov_body["statement_page_count"], 4);
    assert_eq!(nov_body["statement_page_image_urls"].as_array().map(Vec::len), Some(4));
    let nov_boxes = nov_body["statement_line_bounding_boxes"]
        .as_array()
        .expect("bounding boxes array");
    assert_eq!(nov_boxes.len(), 22);
    for page_idx in 0..4_i64 {
        assert!(
            nov_boxes.iter().any(|b| b["page"].as_i64() == Some(page_idx)),
            "expected at least one statement line bbox on page {page_idx}"
        );
        let page_resp = app
            .get(format!(
                "/w/manila-trading/reconciliations/{nov_rec_id}/statement-pages/{page_idx}"
            ))
            .acting_as(&demo_user)
            .await;
        assert_eq!(page_resp.status(), 200);
        assert_eq!(page_resp.header("cache-control"), Some("private, no-store"));
        assert!(page_resp.text().contains("<svg"));
    }

    Ok(())
}

#[laravel::test]
async fn money_and_exchange_rate_service_use_exact_decimals_with_inverse_lookup(
    _app: Application,
) -> laravel::Result<()> {
    let ws_id = setup_workspace("fx-test", "PHP").await?;

    let rate_date = Date::new(2026, 12, 1).expect("valid date");
    let usd_to_php = Decimal::from_str("58.50000000").expect("valid decimal");
    ExchangeRateService::upsert_rate(ws_id, "USD", "PHP", usd_to_php, rate_date, "manual").await?;

    let usd = Money::parse("100.25", "usd")?;
    let converted = ExchangeRateService::convert_to_functional(ws_id, &usd, "PHP", rate_date).await?;
    assert_eq!(converted.functional.currency(), "PHP");
    assert_eq!(
        *converted.functional.amount(),
        Decimal::from_str("5864.62500000").expect("exact product")
    );

    // Inverse lookup works when only USD->PHP is stored
    let inverse = ExchangeRateService::resolve_rate(ws_id, "PHP", "USD", rate_date).await?;
    assert!(inverse > Decimal::from(0_i64));

    // Currency mismatch on Money::checked_add fails
    let php = Money::parse("10.00", "PHP")?;
    assert!(usd.checked_add(&php).is_err());

    Ok(())
}

#[laravel::test]
async fn db_triggers_enforce_balance_immutability_void_guard_period_lock_and_multicurrency(
    _app: Application,
) -> laravel::Result<()> {
    let ws_id = setup_workspace("ledger-triggers", "PHP").await?;

    let bank_id = account_id_by_number(ws_id, "10200").await?;
    let rev_id = account_id_by_number(ws_id, "40100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");

    // 1. Unbalanced posted journal rejected by deferred functional-currency trigger
    let unbalanced_res = db::transaction(async move |tx| {
        let header_id = str::uuid();
        db::query!(
            tx,
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, currency_code
             )
             VALUES ({header_id}, {ws_id}, 'JE-UNBAL-1', {entry_date}, 'journal', 'draft', 'Bad', 'PHP')"
        )
        .insert()
        .await?;

        let l1 = str::uuid();
        let l2 = str::uuid();
        let d1 = Decimal::from_str("100.00000000").unwrap();
        let c2 = Decimal::from_str("99.99000000").unwrap();
        let zero = Decimal::from(0_i64);
        let one = Decimal::from(1_i64);

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES
                 ({l1}, {ws_id}, {header_id}, 1, {bank_id}, {d1}, {zero}, 'PHP', {one}, {d1}, {zero}),
                 ({l2}, {ws_id}, {header_id}, 2, {rev_id}, {zero}, {c2}, 'PHP', {one}, {zero}, {c2})"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "UPDATE journal_headers SET status = 'posted', posted_at = now(), posted_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {header_id}"
        )
        .update()
        .await?;

        Ok(())
    })
    .await;
    assert!(
        unbalanced_res.is_err(),
        "Unbalanced posted journal must be rejected at commit"
    );

    // 2. Multi-currency balanced posted journal (USD -> PHP @ 58.50) succeeds
    let posted_header_id = str::uuid();
    let posted_line_id = str::uuid();
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, currency_code
             )
             VALUES ({posted_header_id}, {ws_id}, 'JE-FX-1', {entry_date}, 'pay_in', 'draft', 'USD Sale', 'USD')"
        )
        .insert()
        .await?;

        let l2 = str::uuid();
        let func = Decimal::from_str("5850.00000000").unwrap();
        let fgn = Decimal::from_str("100.00000000").unwrap();
        let rate = Decimal::from_str("58.50000000").unwrap();
        let zero = Decimal::from(0_i64);

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES
                 ({posted_line_id}, {ws_id}, {posted_header_id}, 1, {bank_id}, {func}, {zero}, 'USD', {rate}, {fgn}, {zero}),
                 ({l2}, {ws_id}, {posted_header_id}, 2, {rev_id}, {zero}, {func}, 'USD', {rate}, {zero}, {fgn})"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "UPDATE journal_headers SET status = 'posted', posted_at = now(), posted_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {posted_header_id}"
        )
        .update()
        .await?;

        Ok(())
    })
    .await?;

    // 3. Posted immutability: modifying description, deleting header, or modifying lines is rejected
    assert!(
        db::query!("UPDATE journal_headers SET description = 'Tampered' WHERE id = {posted_header_id}")
            .update()
            .await
            .is_err()
    );
    assert!(
        db::query!("DELETE FROM journal_headers WHERE id = {posted_header_id}")
            .delete()
            .await
            .is_err()
    );
    assert!(
        db::query!("DELETE FROM journal_lines WHERE id = {posted_line_id}")
            .delete()
            .await
            .is_err()
    );

    // 4. Void-rewrite guard (0051): voiding while rewriting financial fields is blocked
    assert!(
        db::query!(
            "UPDATE journal_headers
             SET status = 'void', description = 'Rewritten during void', voided_at = now(), voided_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id)
             WHERE id = {posted_header_id}"
        )
        .update()
        .await
        .is_err()
    );

    // Clean void without financial field mutation succeeds, and subsequent edits are blocked
    db::query!("UPDATE journal_headers SET status = 'void', voided_at = now(), voided_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {posted_header_id}")
        .update()
        .await?;

    assert!(
        db::query!("UPDATE journal_headers SET status = 'posted' WHERE id = {posted_header_id}")
            .update()
            .await
            .is_err()
    );

    // 5. Period lock: post a journal on 2026-11-15 while period is open, then close through 2026-11-30
    let prior_date = Date::new(2026, 11, 15).expect("valid date");
    let closed_period_header_id = str::uuid();
    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, currency_code
             )
             VALUES ({closed_period_header_id}, {ws_id}, 'JE-NOV-1', {prior_date}, 'pay_in', 'draft', 'Nov Sale', 'PHP')"
        )
        .insert()
        .await?;

        let l1 = str::uuid();
        let l2 = str::uuid();
        let amt = Decimal::from_str("250.00000000").unwrap();
        let zero = Decimal::from(0_i64);
        let one = Decimal::from(1_i64);

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES
                 ({l1}, {ws_id}, {closed_period_header_id}, 1, {bank_id}, {amt}, {zero}, 'PHP', {one}, {amt}, {zero}),
                 ({l2}, {ws_id}, {closed_period_header_id}, 2, {rev_id}, {zero}, {amt}, 'PHP', {one}, {zero}, {amt})"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "UPDATE journal_headers SET status = 'posted', posted_at = now(), posted_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {closed_period_header_id}"
        )
        .update()
        .await?;

        Ok(())
    })
    .await?;

    let closed_date = Date::new(2026, 11, 30).expect("valid date");
    db::query!("UPDATE workspaces SET books_closed_through = {closed_date} WHERE id = {ws_id}")
        .update()
        .await?;

    let locked_id = str::uuid();
    db::query!(
        "INSERT INTO journal_headers (
             id, workspace_id, entry_number, entry_date, transaction_type, status,
             description, currency_code
         )
         VALUES ({locked_id}, {ws_id}, 'JE-LOCKED-1', {closed_date}, 'journal', 'draft', 'Locked', 'PHP')"
    )
    .insert()
    .await?;
    let locked_post = db::query!(
        "UPDATE journal_headers
         SET status = 'posted', posted_at = now(),
             posted_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id)
         WHERE id = {locked_id}"
    )
    .update()
    .await;
    assert!(
        locked_post.is_err(),
        "Posting on or before books_closed_through must be rejected"
    );

    let locked_void = db::query!(
        "UPDATE journal_headers SET status = 'void', voided_at = now(), voided_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {closed_period_header_id}"
    )
    .update()
    .await;
    assert!(
        locked_void.is_err(),
        "Voiding a posted journal dated on or before books_closed_through must be rejected"
    );

    Ok(())
}

#[laravel::test]
async fn reconciliation_matches_enforces_journal_line_uniqueness(_app: Application) -> laravel::Result<()> {
    let ws_id = setup_workspace("recon-unique", "PHP").await?;

    let bank_id = account_id_by_number(ws_id, "10200").await?;
    let rev_id = account_id_by_number(ws_id, "40100").await?;
    let entry_date = Date::new(2026, 12, 2).expect("valid date");

    let fin_acct_id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({fin_acct_id}, {ws_id}, {bank_id}, 'BPI Checking', 'bank', 'PHP')"
    )
    .insert()
    .await?;

    let header_id = str::uuid();
    let bank_line_id = str::uuid();
    let rev_line_id = str::uuid();
    let amount = Decimal::from_str("1000.00000000").unwrap();
    let amount_tx = amount.clone();
    let zero = Decimal::from(0_i64);
    let one = Decimal::from(1_i64);

    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, currency_code
             )
             VALUES ({header_id}, {ws_id}, 'JE-REC-1', {entry_date}, 'pay_in', 'draft', 'Deposit', 'PHP')"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES
                 ({bank_line_id}, {ws_id}, {header_id}, 1, {bank_id}, {amount_tx}, {zero}, 'PHP', {one}, {amount_tx}, {zero}),
                 ({rev_line_id}, {ws_id}, {header_id}, 2, {rev_id}, {zero}, {amount_tx}, 'PHP', {one}, {zero}, {amount_tx})"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "UPDATE journal_headers SET status = 'posted', posted_at = now(), posted_by = (SELECT created_by FROM workspaces WHERE workspaces.id = journal_headers.workspace_id) WHERE id = {header_id}"
        )
        .update()
        .await?;

        Ok(())
    })
    .await?;

    let recon_id = str::uuid();
    let start = Date::new(2026, 12, 1).expect("valid date");
    let end = Date::new(2026, 12, 31).expect("valid date");
    db::query!(
        "INSERT INTO reconciliations (
             id, workspace_id, financial_account_id, statement_start_date,
             statement_end_date, statement_ending_balance
         )
         VALUES ({recon_id}, {ws_id}, {fin_acct_id}, {start}, {end}, {amount})"
    )
    .insert()
    .await?;

    let stmt_line_1 = str::uuid();
    let stmt_line_2 = str::uuid();
    db::query!(
        "INSERT INTO statement_lines (id, workspace_id, reconciliation_id, transaction_date, description, amount)
         VALUES
             ({stmt_line_1}, {ws_id}, {recon_id}, {entry_date}, 'Deposit #1', {amount}),
             ({stmt_line_2}, {ws_id}, {recon_id}, {entry_date}, 'Deposit #2', {amount})"
    )
    .insert()
    .await?;

    // First match succeeds
    let match_1 = str::uuid();
    db::query!(
        "INSERT INTO reconciliation_matches (
             id, workspace_id, reconciliation_id, statement_line_id, journal_line_id, matched_amount
         )
         VALUES ({match_1}, {ws_id}, {recon_id}, {stmt_line_1}, {bank_line_id}, {amount})"
    )
    .insert()
    .await?;

    // Matching the same journal_line_id to another statement_line_id MUST fail
    let match_2 = str::uuid();
    let duplicate = db::query!(
        "INSERT INTO reconciliation_matches (
             id, workspace_id, reconciliation_id, statement_line_id, journal_line_id, matched_amount
         )
         VALUES ({match_2}, {ws_id}, {recon_id}, {stmt_line_2}, {bank_line_id}, {amount})"
    )
    .insert()
    .await;

    assert!(
        duplicate.is_err(),
        "UNIQUE (journal_line_id) must prevent double-clearing a journal line"
    );
    assert!(db::is_unique_violation(&duplicate.unwrap_err()));

    Ok(())
}
