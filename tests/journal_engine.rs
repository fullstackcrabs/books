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

fn transfer_journal_input(
    bank_id: Uuid,
    cash_id: Uuid,
    entry_date: Date,
    description: &str,
    idempotency_key: &str,
) -> laravel::Result<CreateJournalInput> {
    Ok(CreateJournalInput {
        entry_date,
        transaction_type: TransactionKind::Transfer,
        description: description.to_string(),
        reference: None,
        currency_code: "PHP".into(),
        exchange_rate: None,
        party_id: None,
        idempotency_key: Some(idempotency_key.to_string()),
        lines: JournalService::build_transfer_lines(bank_id, cash_id, Decimal::from(100_i64), None, None)?,
    })
}

async fn operation_row_count(ws_id: Uuid, key: &str) -> laravel::Result<i64> {
    with_admin_context(async move || {
        let count: Option<i64> = db::query!(
            "SELECT COUNT(*)::BIGINT
             FROM operation_idempotency
             WHERE workspace_id = {ws_id}
               AND operation = 'journal.create'
               AND idempotency_key = {key}"
        )
        .scalar()
        .await?;
        Ok(count.unwrap_or(0))
    })
    .await
}

async fn infinite_operation_row_count(ws_id: Uuid, key: &str) -> laravel::Result<i64> {
    with_admin_context(async move || {
        let count: Option<i64> = db::query!(
            "SELECT COUNT(*)::BIGINT
             FROM operation_idempotency
             WHERE workspace_id = {ws_id}
               AND operation = 'journal.create'
               AND idempotency_key = {key}
               AND expires_at = TIMESTAMPTZ 'infinity'"
        )
        .scalar()
        .await?;
        Ok(count.unwrap_or(0))
    })
    .await
}

#[laravel::test]
async fn journal_create_idempotency_rows_are_non_expiring(_app: Application) -> laravel::Result<()> {
    let owner_id = create_test_user("Retention Owner", "retention-owner@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-idempotency-retention", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");
    let key = "idem-retention-proof";

    let input = transfer_journal_input(bank_id, cash_id, entry_date, "Retention proof transfer", key)?;
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, input, false).await
    })
    .await?;

    assert_eq!(operation_row_count(ws_id, key).await?, 1);
    assert_eq!(infinite_operation_row_count(ws_id, key).await?, 1);

    Ok(())
}

#[laravel::test]
async fn deleting_a_draft_retires_its_journal_create_replay_key(_app: Application) -> laravel::Result<()> {
    let owner_id = create_test_user("Draft Idem Owner", "draft-idem-owner@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-draft-idempotency-delete", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");
    let key = "idem-draft-delete";

    let input = transfer_journal_input(bank_id, cash_id, entry_date, "Deleted draft transfer", key)?;
    let first = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, input, false).await
    })
    .await?;
    assert_eq!(first.header.status, "draft");
    assert_eq!(operation_row_count(ws_id, key).await?, 1);

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::delete_draft(ws_id, owner_id, first.header.id).await
    })
    .await?;
    assert_eq!(operation_row_count(ws_id, key).await?, 0);

    let replay_input = transfer_journal_input(bank_id, cash_id, entry_date, "Deleted draft transfer", key)?;
    let replayed = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, replay_input, false).await
    })
    .await?;
    assert_ne!(replayed.header.id, first.header.id);
    assert_eq!(replayed.header.status, "draft");
    assert_eq!(replayed.lines.len(), 2);
    assert!(replayed.lines.iter().any(|line| line.account_id == bank_id));
    assert!(replayed.lines.iter().any(|line| line.account_id == cash_id));
    let mut replay_debits = Decimal::from(0_i64);
    let mut replay_credits = Decimal::from(0_i64);
    for line in &replayed.lines {
        replay_debits = (&replay_debits + &line.debit).round(8);
        replay_credits = (&replay_credits + &line.credit).round(8);
    }
    assert_eq!(replay_debits, replay_credits);
    assert_eq!(operation_row_count(ws_id, key).await?, 1);

    let replay_again_input = transfer_journal_input(bank_id, cash_id, entry_date, "Deleted draft transfer", key)?;
    let replayed_again = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, replay_again_input, false).await
    })
    .await?;
    assert_eq!(replayed_again.header.id, replayed.header.id);

    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::delete_draft(ws_id, owner_id, replayed.header.id).await
    })
    .await?;

    let changed_input = transfer_journal_input(bank_id, cash_id, entry_date, "Changed after draft deletion", key)?;
    let changed = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, changed_input, false).await
    })
    .await?;
    assert_eq!(changed.header.status, "draft");
    assert_eq!(changed.header.description, "Changed after draft deletion");

    let posted_key = "idem-posted-retained";
    let posted_input = transfer_journal_input(bank_id, cash_id, entry_date, "Posted retained transfer", posted_key)?;
    let posted = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, posted_input, true).await
    })
    .await?;
    let delete_posted = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::delete_draft(ws_id, owner_id, posted.header.id).await
    })
    .await;
    assert!(delete_posted.is_err());
    assert_eq!(operation_row_count(ws_id, posted_key).await?, 1);
    assert_eq!(infinite_operation_row_count(ws_id, posted_key).await?, 1);

    let posted_replay_input =
        transfer_journal_input(bank_id, cash_id, entry_date, "Posted retained transfer", posted_key)?;
    let posted_replayed = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, posted_replay_input, true).await
    })
    .await?;
    assert_eq!(posted_replayed.header.id, posted.header.id);

    Ok(())
}

#[laravel::test]
async fn orphaned_legacy_replay_rows_self_heal_into_fresh_draft(_app: Application) -> laravel::Result<()> {
    let owner_id = create_test_user("Orphan Idem Owner", "orphan-idem-owner@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-orphaned-idempotency", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");
    let key = "idem-orphaned-legacy-draft";

    let input = transfer_journal_input(bank_id, cash_id, entry_date, "Orphaned legacy draft", key)?;
    let original = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, input, false).await
    })
    .await?;
    assert_eq!(original.header.status, "draft");
    assert_eq!(operation_row_count(ws_id, key).await?, 1);
    let original_id = original.header.id;

    with_admin_context(async move || {
        db::query!(
            "DELETE FROM journal_headers
             WHERE workspace_id = {ws_id} AND id = {original_id}"
        )
        .delete()
        .await?;
        Ok(())
    })
    .await?;
    assert_eq!(operation_row_count(ws_id, key).await?, 1);

    let replay_input = transfer_journal_input(bank_id, cash_id, entry_date, "Orphaned legacy draft", key)?;
    let recreated = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, replay_input, false).await
    })
    .await?;
    assert_ne!(recreated.header.id, original.header.id);
    assert_eq!(recreated.header.status, "draft");
    assert_eq!(recreated.lines.len(), 2);
    assert!(recreated.lines.iter().any(|line| line.account_id == bank_id));
    assert!(recreated.lines.iter().any(|line| line.account_id == cash_id));
    let mut recreated_debits = Decimal::from(0_i64);
    let mut recreated_credits = Decimal::from(0_i64);
    for line in &recreated.lines {
        recreated_debits = (&recreated_debits + &line.debit).round(8);
        recreated_credits = (&recreated_credits + &line.credit).round(8);
    }
    assert_eq!(recreated_debits, recreated_credits);

    let (metadata_count, recreated_metadata_count): (i64, i64) = with_admin_context(async move || {
        let count: Option<i64> = db::query!(
            "SELECT COUNT(*)::BIGINT
             FROM operation_idempotency
             WHERE workspace_id = {ws_id}
               AND operation = 'journal.create'
               AND idempotency_key = {key}"
        )
        .scalar()
        .await?;
        let recreated_id = recreated.header.id.to_string();
        let matching_count: Option<i64> = db::query!(
            "SELECT COUNT(*)::BIGINT
             FROM operation_idempotency
             WHERE workspace_id = {ws_id}
               AND operation = 'journal.create'
               AND idempotency_key = {key}
               AND response_body->>'journal_id' = {recreated_id}"
        )
        .scalar()
        .await?;
        Ok((count.unwrap_or(0), matching_count.unwrap_or(0)))
    })
    .await?;
    assert_eq!(metadata_count, 1);
    assert_eq!(recreated_metadata_count, 1);

    let second_replay_input = transfer_journal_input(bank_id, cash_id, entry_date, "Orphaned legacy draft", key)?;
    let second_replay = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, second_replay_input, false).await
    })
    .await?;
    assert_eq!(second_replay.header.id, recreated.header.id);

    Ok(())
}

#[laravel::test]
async fn journal_idempotency_replay_survives_operation_expiry(_app: Application) -> laravel::Result<()> {
    let owner_id = create_test_user("Durable Owner", "durable-owner@journal-engine.test").await?;
    let ws_id = setup_workspace_with_owner("je-durable-idempotency", "PHP", owner_id).await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let entry_date = Date::new(2026, 12, 5).expect("valid date");
    let key = "idem-durable-replay";

    let input = transfer_journal_input(bank_id, cash_id, entry_date, "Durable replay transfer", key)?;
    let created = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, input, true).await
    })
    .await?;

    with_admin_context(async move || {
        db::query!(
            "UPDATE operation_idempotency
             SET expires_at = now() - INTERVAL '1 minute'
             WHERE workspace_id = {ws_id}
               AND operation = 'journal.create'
               AND idempotency_key = {key}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;

    let replay_input = transfer_journal_input(bank_id, cash_id, entry_date, "Durable replay transfer", key)?;
    let replayed = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, replay_input, true).await
    })
    .await?;
    assert_eq!(replayed.header.id, created.header.id);

    let conflict_input = transfer_journal_input(bank_id, cash_id, entry_date, "Changed durable replay transfer", key)?;
    let conflict = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, conflict_input, true).await
    })
    .await;
    let conflict_message = conflict.expect_err("conflicting payload must fail").to_string();
    assert!(conflict_message.contains("Idempotency key conflict"));

    let journal_count: i64 = with_admin_context(async move || {
        let count: Option<i64> = db::query!(
            "SELECT COUNT(*)::BIGINT
             FROM journal_headers
             WHERE workspace_id = {ws_id} AND idempotency_key = {key}"
        )
        .scalar()
        .await?;
        Ok(count.unwrap_or(0))
    })
    .await?;
    assert_eq!(journal_count, 1);

    Ok(())
}

async fn fx_tie_break_amounts(
    slug: &str,
    reverse_tie_lines: bool,
    tie_on_debit: bool,
) -> laravel::Result<Vec<(String, String, String)>> {
    let owner_id = create_test_user("FX Tie Owner", &format!("{slug}@journal-engine.test")).await?;
    let ws_id = setup_workspace_with_owner(slug, "PHP", owner_id).await?;
    let cash_id = account_by_number(ws_id, "10100").await?;
    let bank_id = account_by_number(ws_id, "10200").await?;
    let rev_id = account_by_number(ws_id, "40100").await?;
    let zero = Decimal::from(0_i64);
    let small = Decimal::from_str("0.00000001").expect("exact small amount");
    let small_total = Decimal::from_str("0.00000002").expect("exact total amount");
    let line = |account_id, debit: Decimal, credit: Decimal| app::accounting::journal::JournalLineInput {
        account_id,
        description: None,
        debit,
        credit,
        party_id: None,
        tax_code_id: None,
        dimension_id: None,
    };
    let (cash_line, bank_line, balancing_line) = if tie_on_debit {
        (
            line(cash_id, small.clone(), zero.clone()),
            line(bank_id, small.clone(), zero.clone()),
            line(rev_id, zero.clone(), small_total),
        )
    } else {
        (
            line(cash_id, zero.clone(), small.clone()),
            line(bank_id, zero.clone(), small.clone()),
            line(rev_id, small_total, zero.clone()),
        )
    };
    let mut lines = if reverse_tie_lines {
        vec![bank_line, cash_line]
    } else {
        vec![cash_line, bank_line]
    };
    lines.push(balancing_line);
    let input = CreateJournalInput {
        entry_date: Date::new(2026, 12, 5).expect("valid date"),
        transaction_type: TransactionKind::Journal,
        description: "FX tie-break ordering regression".into(),
        reference: Some(format!("FX-TIE-{slug}")),
        currency_code: "USD".into(),
        exchange_rate: Some(Decimal::from_str("1.4").expect("exact rate")),
        party_id: None,
        idempotency_key: Some(format!("fx-tie-{slug}")),
        lines,
    };
    let created = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::create_journal(ws_id, "PHP", owner_id, input, true).await
    })
    .await?;
    let amounts: Vec<(String, String, String)> = db::query!(
        "SELECT accounts.account_number, journal_lines.debit::text, journal_lines.credit::text
         FROM journal_lines
         JOIN accounts ON accounts.id = journal_lines.account_id
         WHERE journal_lines.workspace_id = {ws_id}
           AND journal_lines.journal_header_id = {created.header.id}
         ORDER BY accounts.account_number"
    )
    .select_as()
    .await?;
    Ok(amounts)
}

#[laravel::test]
async fn journal_fx_rounding_residual_tie_break_is_order_invariant(_app: Application) -> laravel::Result<()> {
    for (side, expected) in [
        (
            true,
            vec![
                ("10100".to_string(), "0.00000002".to_string(), "0.00000000".to_string()),
                ("10200".to_string(), "0.00000001".to_string(), "0.00000000".to_string()),
                ("40100".to_string(), "0.00000000".to_string(), "0.00000003".to_string()),
            ],
        ),
        (
            false,
            vec![
                ("10100".to_string(), "0.00000000".to_string(), "0.00000002".to_string()),
                ("10200".to_string(), "0.00000000".to_string(), "0.00000001".to_string()),
                ("40100".to_string(), "0.00000003".to_string(), "0.00000000".to_string()),
            ],
        ),
    ] {
        let forward = fx_tie_break_amounts(&format!("je-fx-tie-forward-{side}"), false, side).await?;
        let reversed = fx_tie_break_amounts(&format!("je-fx-tie-reversed-{side}"), true, side).await?;
        assert_eq!(
            forward, expected,
            "canonical tie-break target changed on the shorter side"
        );
        assert_eq!(forward, reversed, "FX residual allocation depended on input line order");
    }
    Ok(())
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
                    dimension_id: Some(Some(dim_id)),
                    location_dimension_id: None,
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

    // Description-only metadata edit omitting dimension_id must preserve existing dimensions
    let posted_id = updated_meta.header.id;
    let first_line_id = updated_meta.lines[0].id;
    let desc_only = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::update_posted_metadata(
            ws_id,
            owner_id,
            posted_id,
            UpdatePostedMetadataInput {
                reference: None,
                line_updates: vec![PostedLineMetadataUpdate {
                    line_id: first_line_id,
                    description: Some("Second note".into()),
                    dimension_id: None,
                    location_dimension_id: None,
                }],
            },
        )
        .await
    })
    .await?;
    assert!(
        desc_only.lines.iter().all(|l| l.dimension_id == Some(dim_id)),
        "Description-only posted metadata edit must not erase existing dimensions"
    );

    // Explicit `dimension_id: null` clears the dimension across sibling lines on pay_in
    let parsed_clear: PostedLineMetadataUpdate =
        serde_json::from_value(json!({ "line_id": first_line_id, "dimension_id": null }))
            .expect("deserialize explicit null");
    assert_eq!(parsed_clear.dimension_id, Some(None));
    let cleared = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::update_posted_metadata(
            ws_id,
            owner_id,
            posted_id,
            UpdatePostedMetadataInput {
                reference: None,
                line_updates: vec![parsed_clear],
            },
        )
        .await
    })
    .await?;
    assert!(
        cleared.lines.iter().all(|l| l.dimension_id.is_none()),
        "Explicit dimension_id: null must clear posted dimension"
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

    // Voiding a reversal journal must be rejected so original + replacement cannot both remain posted
    let rev_id_to_void = amended.reversal.header.id;
    let void_reversal = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::void_journal(ws_id, owner_id, rev_id_to_void).await
    })
    .await;
    assert!(void_reversal.is_err(), "Voiding a reversal journal must be rejected");

    // Closing period through Dec 5 blocks posted metadata edits on Dec 5 journals
    let orig_id = orig.header.id;
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        PeriodCloseService::close_period(ws_id, dec_05, owner_id).await
    })
    .await?;
    let closed_meta = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Accountant, async move |_ctx| {
        JournalService::update_posted_metadata(
            ws_id,
            owner_id,
            orig_id,
            UpdatePostedMetadataInput {
                reference: Some("CLOSED-EDIT".into()),
                line_updates: vec![],
            },
        )
        .await
    })
    .await;
    assert!(
        closed_meta.is_err(),
        "Posted metadata edit inside a closed period must be rejected"
    );
    with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, async move |_ctx| {
        PeriodCloseService::reopen_period(ws_id, None, "Reopen after closed metadata check", owner_id).await
    })
    .await?;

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
            "password": "password123",
            "password_confirmation": "password123"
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
            "password": "password123",
            "password_confirmation": "password123"
        }))
        .await;
    bk_reg.assert_status(201);
    let bk_id = bk_reg.json()["user"]["id"].as_i64().unwrap();

    let acct_reg = app
        .post("/auth/register")
        .json(json!({
            "name": "Accountant HTTP",
            "email": "accountant-http@phase2.test",
            "password": "password123",
            "password_confirmation": "password123"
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

    // 3. Accountant can post (200), update posted reference-only metadata (200), and close period (200),
    //    while Bookkeeper is blocked (403) from mutating posted metadata, and Accountant CANNOT reopen (403).
    let acct_post = app
        .post(format!("/w/phase2-http/transactions/{draft_id}/post"))
        .with_cookies_from(&acct_reg)
        .await;
    acct_post.assert_status(200);
    assert_eq!(acct_post.json()["transaction"]["header"]["status"], "posted");

    let bk_posted_edit = app
        .put(format!("/w/phase2-http/transactions/{draft_id}"))
        .with_cookies_from(&bk_reg)
        .json(json!({ "reference": "BK-SHOULD-FAIL" }))
        .await;
    bk_posted_edit.assert_status(403);

    let acct_ref_only = app
        .put(format!("/w/phase2-http/transactions/{draft_id}"))
        .with_cookies_from(&acct_reg)
        .json(json!({ "reference": "REF-ONLY-OK" }))
        .await;
    acct_ref_only.assert_status(200);
    assert_eq!(
        acct_ref_only.json()["transaction"]["header"]["reference"],
        "REF-ONLY-OK"
    );

    // Mixed financial + metadata edit on a posted journal must be rejected with 422, not silently dropped
    let acct_mixed_posted = app
        .put(format!("/w/phase2-http/transactions/{draft_id}"))
        .with_cookies_from(&acct_reg)
        .json(json!({
            "reference": "SHOULD-NOT-SAVE",
            "entry_date": "2026-12-06"
        }))
        .await;
    acct_mixed_posted.assert_status(422);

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

        // Deactivating an unmapped system account must still be blocked
        let unmapped_sys_id = str::uuid();
        db::query!(
            "INSERT INTO accounts (id, workspace_id, account_number, name, account_type, normal_balance, currency_code, is_system, is_active)
             VALUES ({unmapped_sys_id}, {ws_id}, '10999', 'Unmapped System Asset', 'asset', 'debit', 'PHP', TRUE, TRUE)"
        )
        .insert()
        .await?;
        let sys_deact = AccountService::deactivate(ws_id, unmapped_sys_id).await;
        assert!(
            sys_deact.is_err(),
            "Deactivating a system account must be rejected even when unmapped"
        );

        // Repointing a mapping to an account of the wrong type must fail (including seeded fx/equity/tax keys)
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

        let fx_gain_mapping = mappings
            .iter()
            .find(|m| m.mapping_type == "fx" && m.source_key == "fx_gain")
            .expect("fx.fx_gain mapping");
        let wrong_fx = CategoryMappingService::update_mapping(ws_id, fx_gain_mapping.id, bank_id, None).await;
        assert!(
            wrong_fx.is_err(),
            "Mapping fx.fx_gain to an asset account must be rejected"
        );

        let owner_eq_mapping = mappings
            .iter()
            .find(|m| m.mapping_type == "core" && m.source_key == "owner_equity")
            .expect("core.owner_equity mapping");
        let wrong_eq = CategoryMappingService::update_mapping(ws_id, owner_eq_mapping.id, bank_id, None).await;
        assert!(
            wrong_eq.is_err(),
            "Mapping core.owner_equity to an asset account must be rejected"
        );

        let wht_mapping = mappings
            .iter()
            .find(|m| m.mapping_type == "tax" && m.source_key == "withholding_tax_payable")
            .expect("tax.withholding_tax_payable mapping");
        let wrong_wht = CategoryMappingService::update_mapping(ws_id, wht_mapping.id, bank_id, None).await;
        assert!(
            wrong_wht.is_err(),
            "Mapping tax.withholding_tax_payable to an asset account must be rejected"
        );

        // Deactivating a custom account after draft creation blocks post_draft
        let draft_for_deact = JournalService::create_journal(
            ws_id,
            "PHP",
            acct_id,
            CreateJournalInput {
                entry_date: Date::new(2026, 12, 5).expect("valid"),
                transaction_type: TransactionKind::Journal,
                description: "Draft using child account".into(),
                reference: None,
                currency_code: "PHP".into(),
                exchange_rate: None,
                party_id: None,
                idempotency_key: None,
                lines: vec![
                    app::accounting::JournalLineInput {
                        account_id: child.id,
                        description: None,
                        debit: Decimal::from(100_i64),
                        credit: Decimal::from(0_i64),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                    app::accounting::JournalLineInput {
                        account_id: rev_id,
                        description: None,
                        debit: Decimal::from(0_i64),
                        credit: Decimal::from(100_i64),
                        party_id: None,
                        tax_code_id: None,
                        dimension_id: None,
                    },
                ],
            },
            false,
        )
        .await?;
        AccountService::deactivate(ws_id, child.id).await?;
        let post_inactive = JournalService::post_draft(ws_id, acct_id, draft_for_deact.header.id).await;
        assert!(
            post_inactive.is_err(),
            "Posting a draft that references a now-inactive account must fail"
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
        // AI classification carries provider confidence/probability scores, not ledger money;
        // row amounts and dates cross that boundary only as canonical strings.
        if path.file_name().and_then(|s| s.to_str()) == Some("classification.rs") {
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
