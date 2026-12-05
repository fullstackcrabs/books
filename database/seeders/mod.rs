use std::str::FromStr;

use laravel::db::{self, seeder};
use laravel::hash;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;

use crate::accounting::{CoaPreset, ExchangeRateService, apply_coa_preset, seed_ph_bir_tax_codes};

#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    seed_demo_workspaces().await
}

pub async fn seed_demo_workspaces() -> laravel::Result<()> {
    let owner_id = ensure_demo_user("Demo Owner", "demo@books.local", "password").await?;

    let ph_ws_id = ensure_workspace("Manila Trading Co.", "manila-trading", "PHP", "Asia/Manila", owner_id).await?;

    apply_coa_preset(ph_ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    seed_ph_bir_tax_codes(ph_ws_id).await?;

    let rate_date = Date::new(2026, 12, 1).map_err(|e| laravel::Error::msg(format!("invalid seed date: {e}")))?;
    let usd_to_php = Decimal::from_str("58.50000000").map_err(|e| laravel::Error::msg(e.to_string()))?;
    ExchangeRateService::upsert_rate(ph_ws_id, "USD", "PHP", usd_to_php, rate_date, "bsp_reference").await?;

    seed_balanced_demo_journal(
        ph_ws_id,
        owner_id,
        "JE-2026-000001",
        rate_date,
        "pay_in",
        "Export consulting invoice collected in USD",
        "USD",
        "10200",
        "40200",
        "58500.00000000",
        "1000.00000000",
        "58.50000000",
    )
    .await?;

    let usd_ws_id = ensure_workspace(
        "Pacific Digital LLC",
        "pacific-digital",
        "USD",
        "America/Los_Angeles",
        owner_id,
    )
    .await?;

    apply_coa_preset(usd_ws_id, "USD", CoaPreset::GeneralSmallBusiness).await?;

    let php_to_usd = Decimal::from_str("0.01709402").map_err(|e| laravel::Error::msg(e.to_string()))?;
    ExchangeRateService::upsert_rate(usd_ws_id, "PHP", "USD", php_to_usd, rate_date, "manual").await?;

    seed_balanced_demo_journal(
        usd_ws_id,
        owner_id,
        "JE-2026-000001",
        rate_date,
        "pay_in",
        "Initial SaaS subscription revenue",
        "USD",
        "10200",
        "40100",
        "2500.00000000",
        "2500.00000000",
        "1.00000000",
    )
    .await?;

    Ok(())
}

async fn ensure_demo_user(name: &str, email: &str, password: &str) -> laravel::Result<i64> {
    if let Some(id) = db::query!("SELECT id FROM users WHERE email = {email}")
        .scalar::<i64>()
        .await?
    {
        return Ok(id);
    }

    let password_hash = hash::make(password).await?;
    let id: i64 = db::query!(
        "INSERT INTO users (name, email, email_verified_at, password, created_at, updated_at)
         VALUES ({name}, {email}, now(), {password_hash}, now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .ok_or_else(|| laravel::Error::msg("Failed to insert demo user"))?;

    Ok(id)
}

async fn ensure_workspace(
    name: &str,
    slug: &str,
    functional_currency: &str,
    timezone: &str,
    owner_user_id: i64,
) -> laravel::Result<Uuid> {
    if let Some(id) = db::query!("SELECT id FROM workspaces WHERE slug = {slug}")
        .scalar::<Uuid>()
        .await?
    {
        return Ok(id);
    }

    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, {name}, {slug}, {functional_currency}, {timezone}, {owner_user_id})"
    )
    .insert()
    .await?;

    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {owner_user_id}, 'owner')
         ON CONFLICT (workspace_id, user_id) DO NOTHING"
    )
    .insert()
    .await?;

    Ok(ws_id)
}

#[allow(clippy::too_many_arguments)]
async fn seed_balanced_demo_journal(
    workspace_id: Uuid,
    actor_user_id: i64,
    entry_number: &str,
    entry_date: Date,
    transaction_type: &str,
    description: &str,
    currency_code: &str,
    debit_account_number: &str,
    credit_account_number: &str,
    functional_amount: &str,
    foreign_amount: &str,
    exchange_rate: &str,
) -> laravel::Result<()> {
    let exists: Option<Uuid> = db::query!(
        "SELECT id FROM journal_headers
         WHERE workspace_id = {workspace_id} AND entry_number = {entry_number}"
    )
    .scalar()
    .await?;

    if exists.is_some() {
        return Ok(());
    }

    let debit_account_id: Uuid = db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = {debit_account_number}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("Missing debit account for demo journal"))?;

    let credit_account_id: Uuid = db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = {credit_account_number}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("Missing credit account for demo journal"))?;

    let func = Decimal::from_str(functional_amount).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let fgn = Decimal::from_str(foreign_amount).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let rate = Decimal::from_str(exchange_rate).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let zero = Decimal::from(0_i64);

    let header_id = str::uuid();
    let line1_id = str::uuid();
    let line2_id = str::uuid();

    db::transaction(async move |tx| {
        db::query!(
            tx,
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, currency_code, created_by
             )
             VALUES (
                 {header_id}, {workspace_id}, {entry_number}, {entry_date}, {transaction_type},
                 'draft', {description}, {currency_code}, {actor_user_id}
             )"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id, description,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES (
                 {line1_id}, {workspace_id}, {header_id}, 1, {debit_account_id}, {description},
                 {func}, {zero}, {currency_code}, {rate}, {fgn}, {zero}
             )"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "INSERT INTO journal_lines (
                 id, workspace_id, journal_header_id, line_number, account_id, description,
                 debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit
             )
             VALUES (
                 {line2_id}, {workspace_id}, {header_id}, 2, {credit_account_id}, {description},
                 {zero}, {func}, {currency_code}, {rate}, {zero}, {fgn}
             )"
        )
        .insert()
        .await?;

        db::query!(
            tx,
            "UPDATE journal_headers
             SET status = 'posted', posted_at = now(), posted_by = {actor_user_id}, updated_at = now()
             WHERE id = {header_id}"
        )
        .update()
        .await?;

        Ok(())
    })
    .await
}
