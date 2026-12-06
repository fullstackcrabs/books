use std::collections::HashMap;
use std::str::FromStr;

use laravel::db::{self, seeder};
use laravel::hash;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;

use crate::accounting::{
    AccountCommentService, AccountService, AmendJournalInput, CoaPreset, CreateAccountInput,
    CreateFinancialAccountInput, CreateJournalInput, CreateReconciliationInput, ExchangeRateService,
    FinancialAccountService, JournalLineInput, JournalService, JournalWithLines, PeriodCloseService,
    ReconciliationService, StatementLineInput, TransactionKind, apply_coa_preset, seed_ph_bir_tax_codes,
};
use crate::models::WorkspaceRole;
use crate::tenancy::with_workspace_context;

#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    seed_demo_workspaces().await
}

pub async fn seed_demo_workspaces() -> laravel::Result<()> {
    let app_env = std::env::var("APP_ENV").unwrap_or_else(|_| "local".to_string());
    if app_env.eq_ignore_ascii_case("production") {
        return Err(laravel::Error::msg(
            "Refusing to run demo workspace seeder in production environment",
        ));
    }

    let demo_password = std::env::var("DEMO_SEED_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("demo-{}", str::uuid()));
    let owner_id = ensure_demo_user("Demo Owner", "demo@books.local", &demo_password).await?;

    if let Some(ph_ws_id) =
        ensure_demo_workspace("Manila Trading Co.", "manila-trading", "PHP", "Asia/Manila", owner_id).await?
    {
        with_workspace_context(ph_ws_id, Some(owner_id), WorkspaceRole::Owner, |_| {
            seed_manila_trading(ph_ws_id, owner_id)
        })
        .await?;
    }

    if let Some(usd_ws_id) = ensure_demo_workspace(
        "Pacific Digital LLC",
        "pacific-digital",
        "USD",
        "America/Los_Angeles",
        owner_id,
    )
    .await?
    {
        with_workspace_context(usd_ws_id, Some(owner_id), WorkspaceRole::Owner, |_| {
            seed_pacific_digital(usd_ws_id, owner_id)
        })
        .await?;
    }

    Ok(())
}

fn d(year: i16, month: i8, day: i8) -> laravel::Result<Date> {
    Date::new(year, month, day).map_err(|e| laravel::Error::msg(format!("invalid seed date: {e}")))
}

fn dec(s: &str) -> laravel::Result<Decimal> {
    Decimal::from_str(s).map_err(|e| laravel::Error::msg(format!("invalid seed decimal '{s}': {e}")))
}

struct SeedContext {
    workspace_id: Uuid,
    functional_currency: &'static str,
    actor_user_id: i64,
    accounts: HashMap<String, Uuid>,
    tax_codes: HashMap<String, Uuid>,
}

impl SeedContext {
    async fn load(workspace_id: Uuid, functional_currency: &'static str, actor_user_id: i64) -> laravel::Result<Self> {
        #[derive(db::FromRow)]
        struct AcctPair {
            account_number: Option<String>,
            id: Uuid,
        }
        #[derive(db::FromRow)]
        struct TaxPair {
            code: String,
            id: Uuid,
        }

        let acct_rows: Vec<AcctPair> = db::query!(
            "SELECT account_number, id FROM accounts WHERE workspace_id = {workspace_id} AND account_number IS NOT NULL"
        )
        .select_as()
        .await?;
        let accounts = acct_rows
            .into_iter()
            .filter_map(|r| r.account_number.map(|num| (num, r.id)))
            .collect();

        let tax_rows: Vec<TaxPair> = db::query!("SELECT code, id FROM tax_codes WHERE workspace_id = {workspace_id}")
            .select_as()
            .await?;
        let tax_codes = tax_rows.into_iter().map(|r| (r.code, r.id)).collect();

        Ok(Self {
            workspace_id,
            functional_currency,
            actor_user_id,
            accounts,
            tax_codes,
        })
    }

    fn acct(&self, number: &str) -> laravel::Result<Uuid> {
        self.accounts
            .get(number)
            .copied()
            .ok_or_else(|| laravel::Error::msg(format!("Missing account {number} in demo seeder")))
    }

    fn tax(&self, code: &str) -> laravel::Result<Uuid> {
        self.tax_codes
            .get(code)
            .copied()
            .ok_or_else(|| laravel::Error::msg(format!("Missing tax code {code} in demo seeder")))
    }

    #[allow(clippy::too_many_arguments)]
    fn line(
        &self,
        account_number: &str,
        debit: &str,
        credit: &str,
        description: Option<&str>,
        party_id: Option<Uuid>,
        tax_code: Option<&str>,
        dimension_id: Option<Uuid>,
    ) -> laravel::Result<JournalLineInput> {
        Ok(JournalLineInput {
            account_id: self.acct(account_number)?,
            description: description.map(ToString::to_string),
            debit: dec(debit)?,
            credit: dec(credit)?,
            party_id,
            tax_code_id: match tax_code {
                Some(c) => Some(self.tax(c)?),
                None => None,
            },
            dimension_id,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_journal(
        &self,
        key: &str,
        entry_date: Date,
        transaction_type: TransactionKind,
        description: &str,
        reference: Option<&str>,
        currency_code: &str,
        exchange_rate: Option<&str>,
        party_id: Option<Uuid>,
        lines: Vec<JournalLineInput>,
        post_immediately: bool,
    ) -> laravel::Result<JournalWithLines> {
        let workspace_id = self.workspace_id;
        if let Some(ref_str) = reference
            && let Some(existing_id) = db::query!(
                "SELECT id FROM journal_headers
                 WHERE workspace_id = {workspace_id}
                   AND entry_date = {entry_date}
                   AND reference = {ref_str}
                 LIMIT 1"
            )
            .scalar::<Uuid>()
            .await?
        {
            return JournalService::get_journal(workspace_id, existing_id).await;
        }

        if let Some(existing_id) = db::query!(
            "SELECT id FROM journal_headers
             WHERE workspace_id = {workspace_id}
               AND entry_date = {entry_date}
               AND description = {description}
             LIMIT 1"
        )
        .scalar::<Uuid>()
        .await?
        {
            return JournalService::get_journal(workspace_id, existing_id).await;
        }

        let rate = match exchange_rate {
            Some(r) => Some(dec(r)?),
            None => None,
        };
        JournalService::create_journal(
            self.workspace_id,
            self.functional_currency,
            self.actor_user_id,
            CreateJournalInput {
                entry_date,
                transaction_type,
                description: description.to_string(),
                reference: reference.map(ToString::to_string),
                currency_code: currency_code.to_string(),
                exchange_rate: rate,
                party_id,
                idempotency_key: Some(key.to_string()),
                lines,
            },
            post_immediately,
        )
        .await
    }
}

fn find_line_id(journal: &JournalWithLines, account_id: Uuid) -> laravel::Result<Uuid> {
    journal
        .lines
        .iter()
        .find(|l| l.account_id == account_id)
        .map(|l| l.id)
        .ok_or_else(|| laravel::Error::msg("Missing expected account line on seeded journal"))
}

async fn seed_manila_trading(ws_id: Uuid, owner_id: i64) -> laravel::Result<()> {
    apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    seed_ph_bir_tax_codes(ws_id).await?;

    ExchangeRateService::upsert_rate(
        ws_id,
        "USD",
        "PHP",
        dec("57.80000000")?,
        d(2026, 10, 1)?,
        "bsp_reference",
    )
    .await?;
    ExchangeRateService::upsert_rate(
        ws_id,
        "USD",
        "PHP",
        dec("58.15000000")?,
        d(2026, 11, 1)?,
        "bsp_reference",
    )
    .await?;
    ExchangeRateService::upsert_rate(
        ws_id,
        "USD",
        "PHP",
        dec("58.50000000")?,
        d(2026, 12, 1)?,
        "bsp_reference",
    )
    .await?;

    let ctx = SeedContext::load(ws_id, "PHP", owner_id).await?;

    let ayala = ensure_party(
        ws_id,
        "Ayala Retail Group Inc.",
        "customer",
        Some("000-412-890-000"),
        Some("ap@ayalaretail.ph"),
    )
    .await?;
    let bgc_tech = ensure_party(
        ws_id,
        "BGC Tech Solutions Corp.",
        "customer",
        Some("008-741-220-000"),
        Some("finance@bgctech.ph"),
    )
    .await?;
    let pacific_cloud = ensure_party(
        ws_id,
        "Pacific Cloud Ventures (US)",
        "customer",
        None,
        Some("billing@pacificcloud.io"),
    )
    .await?;
    let makati_prop = ensure_party(
        ws_id,
        "Makati Prime Properties Corp.",
        "vendor",
        Some("004-918-330-000"),
        Some("leasing@makatiprime.ph"),
    )
    .await?;
    let reyes_cpa = ensure_party(
        ws_id,
        "Reyes & Santos CPA Firm",
        "vendor",
        Some("112-450-891-000"),
        Some("billing@reyessantoscpa.ph"),
    )
    .await?;
    let meralco = ensure_party(
        ws_id,
        "Meralco & PLDT Enterprise",
        "vendor",
        Some("000-101-528-000"),
        Some("enterprise@meralco.ph"),
    )
    .await?;
    let globe = ensure_party(
        ws_id,
        "Globe Telecom Inc.",
        "vendor",
        Some("000-312-901-000"),
        Some("enterprise@globe.com.ph"),
    )
    .await?;
    let aws_cloud = ensure_party(
        ws_id,
        "Amazon Web Services (AWS)",
        "vendor",
        Some("009-441-210-000"),
        Some("billing@aws.amazon.com"),
    )
    .await?;
    let metro_dist = ensure_party(
        ws_id,
        "Metro Manila Distributors",
        "vendor",
        Some("005-221-840-000"),
        Some("ar@metromaniladist.ph"),
    )
    .await?;
    let lbc_express = ensure_party(
        ws_id,
        "LBC Express Logistics",
        "vendor",
        Some("000-418-920-000"),
        Some("corporate@lbcexpress.com"),
    )
    .await?;
    let office_warehouse = ensure_party(
        ws_id,
        "Office Warehouse Inc.",
        "vendor",
        Some("004-712-330-000"),
        Some("billing@officewarehouse.com.ph"),
    )
    .await?;
    let founder_owner = ensure_party(
        ws_id,
        "Marco Reyes (Owner)",
        "other",
        Some("198-440-112-000"),
        Some("marco@manilatrading.ph"),
    )
    .await?;
    let petty_custodian = ensure_party(
        ws_id,
        "Elena Cruz (Petty Cash Custodian)",
        "employee",
        Some("214-882-510-000"),
        Some("elena.cruz@manilatrading.ph"),
    )
    .await?;
    let payroll_staff = ensure_party(
        ws_id,
        "Manila Trading Payroll",
        "employee",
        None,
        Some("payroll@manilatrading.ph"),
    )
    .await?;

    let dim_ops = ensure_dimension(ws_id, "department", "OPS", "Operations").await?;
    let dim_sales = ensure_dimension(ws_id, "department", "SALES", "Commercial & Sales").await?;
    let _dim_mnl = ensure_dimension(ws_id, "location", "MNL", "Manila HQ").await?;

    let bank_acct_id = ctx.acct("10200")?;
    let cash_acct_id = ctx.acct("10100")?;
    let bpi_fa_id = ensure_financial_account(
        ws_id,
        "PHP",
        CreateFinancialAccountInput {
            account_id: bank_acct_id,
            name: "BPI Corporate Checking".to_string(),
            institution_name: Some("Bank of the Philippine Islands".to_string()),
            account_mask: Some("4821".to_string()),
            account_kind: "bank".to_string(),
            currency_code: Some("PHP".to_string()),
        },
    )
    .await?;
    let _petty_fa_id = ensure_financial_account(
        ws_id,
        "PHP",
        CreateFinancialAccountInput {
            account_id: cash_acct_id,
            name: "Petty Cash Fund".to_string(),
            institution_name: Some("Manila HQ Safe".to_string()),
            account_mask: Some("0001".to_string()),
            account_kind: "cash".to_string(),
            currency_code: Some("PHP".to_string()),
        },
    )
    .await?;

    // --- October 2026 (closed period after reconciliation) ---
    let oct_cap = ctx
        .seed_journal(
            "demo-ph-2026-10-02-capital",
            d(2026, 10, 2)?,
            TransactionKind::Journal,
            "Owner initial capital infusion",
            Some("CAP-2026-01"),
            "PHP",
            None,
            Some(founder_owner),
            vec![
                ctx.line(
                    "10200",
                    "500000.00",
                    "0",
                    None,
                    Some(founder_owner),
                    None,
                    Some(dim_ops),
                )?,
                ctx.line(
                    "30100",
                    "0",
                    "500000.00",
                    None,
                    Some(founder_owner),
                    None,
                    Some(dim_ops),
                )?,
            ],
            true,
        )
        .await?;

    let oct_petty = ctx
        .seed_journal(
            "demo-ph-2026-10-05-petty",
            d(2026, 10, 5)?,
            TransactionKind::Transfer,
            "Fund Manila HQ petty cash from BPI checking",
            Some("TRF-2026-01"),
            "PHP",
            None,
            Some(petty_custodian),
            vec![
                ctx.line(
                    "10100",
                    "25000.00",
                    "0",
                    None,
                    Some(petty_custodian),
                    None,
                    Some(dim_ops),
                )?,
                ctx.line(
                    "10200",
                    "0",
                    "25000.00",
                    None,
                    Some(petty_custodian),
                    None,
                    Some(dim_ops),
                )?,
            ],
            true,
        )
        .await?;

    let oct_sales = ctx
        .seed_journal(
            "demo-ph-2026-10-12-sales",
            d(2026, 10, 12)?,
            TransactionKind::PayIn,
            "October wholesale vatable sales (12% Output VAT)",
            Some("SI-2026-1001"),
            "PHP",
            None,
            Some(ayala),
            vec![
                ctx.line("10200", "168000.00", "0", None, Some(ayala), None, Some(dim_sales))?,
                ctx.line("40100", "0", "150000.00", None, Some(ayala), None, Some(dim_sales))?,
                ctx.line(
                    "21100",
                    "0",
                    "18000.00",
                    Some("12% Output VAT"),
                    Some(ayala),
                    Some("VAT-12"),
                    Some(dim_sales),
                )?,
            ],
            true,
        )
        .await?;

    let oct_rent = ctx
        .seed_journal(
            "demo-ph-2026-10-18-rent",
            d(2026, 10, 18)?,
            TransactionKind::PayOut,
            "October office rent (12% Input VAT, 5% EWT WC100)",
            Some("OR-2026-4410"),
            "PHP",
            None,
            Some(makati_prop),
            vec![
                ctx.line("60200", "40000.00", "0", None, Some(makati_prop), None, Some(dim_ops))?,
                ctx.line(
                    "12000",
                    "4800.00",
                    "0",
                    Some("12% Input VAT on rent"),
                    Some(makati_prop),
                    Some("VAT-12"),
                    Some(dim_ops),
                )?,
                ctx.line(
                    "21200",
                    "0",
                    "2000.00",
                    Some("5% EWT WC100"),
                    Some(makati_prop),
                    Some("EWT-WC100"),
                    Some(dim_ops),
                )?,
                ctx.line("10200", "0", "42800.00", None, Some(makati_prop), None, Some(dim_ops))?,
            ],
            true,
        )
        .await?;

    let oct_usd = ctx
        .seed_journal(
            "demo-ph-2026-10-25-usd-export",
            d(2026, 10, 25)?,
            TransactionKind::PayIn,
            "Export advisory invoice collected in USD",
            Some("INV-US-104"),
            "USD",
            Some("57.80000000"),
            Some(pacific_cloud),
            vec![
                ctx.line(
                    "10200",
                    "1500.00",
                    "0",
                    None,
                    Some(pacific_cloud),
                    None,
                    Some(dim_sales),
                )?,
                ctx.line(
                    "40200",
                    "0",
                    "1500.00",
                    None,
                    Some(pacific_cloud),
                    None,
                    Some(dim_sales),
                )?,
            ],
            true,
        )
        .await?;

    // Finalize October BPI reconciliation BEFORE closing October period
    ensure_reconciliation_with_matches(
        ws_id,
        owner_id,
        bpi_fa_id,
        d(2026, 10, 1)?,
        d(2026, 10, 31)?,
        dec("0.00")?,
        dec("686900.00")?,
        vec![
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 2)?,
                    description: "BPI Wire — Owner capital deposit".to_string(),
                    reference: Some("CAP-2026-01".to_string()),
                    amount: dec("500000.00")?,
                    external_id: Some("bpi-202610-01".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_cap, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 5)?,
                    description: "Cash withdrawal — Petty cash replenishment".to_string(),
                    reference: Some("TRF-2026-01".to_string()),
                    amount: dec("-25000.00")?,
                    external_id: Some("bpi-202610-02".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_petty, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 12)?,
                    description: "PESONet Credit — Ayala Retail Group Inc.".to_string(),
                    reference: Some("SI-2026-1001".to_string()),
                    amount: dec("168000.00")?,
                    external_id: Some("bpi-202610-03".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_sales, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 18)?,
                    description: "Check #00112 — Makati Prime Properties".to_string(),
                    reference: Some("OR-2026-4410".to_string()),
                    amount: dec("-42800.00")?,
                    external_id: Some("bpi-202610-04".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_rent, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 25)?,
                    description: "SWIFT Inward — Pacific Cloud Ventures ($1,500)".to_string(),
                    reference: Some("INV-US-104".to_string()),
                    amount: dec("86700.00")?,
                    external_id: Some("bpi-202610-05".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_usd, bank_acct_id)?),
            ),
        ],
        true,
    )
    .await?;

    // Seed sub-categories under 60400 (Utilities & Communications) with multi-year / multi-month activity
    // against 20100 (Accounts Payable) so 10200 BPI reconciliation balances remain untouched.
    let utilities_parent_id = ctx.acct("60400")?;
    let elec_id = ensure_child_account(
        ws_id,
        "PHP",
        utilities_parent_id,
        "60410",
        "Electricity & Power",
        "expense",
        Some("utilities"),
        Some("Monthly power and building electricity charges"),
    )
    .await?;
    let telecom_id = ensure_child_account(
        ws_id,
        "PHP",
        utilities_parent_id,
        "60420",
        "Internet & Cloud Telecom",
        "expense",
        Some("utilities"),
        Some("Dedicated fiber internet, VoIP, and cloud telecom"),
    )
    .await?;
    let ap_id = ctx.acct("20100")?;

    let has_hist_subcat: bool = db::query!(
        "SELECT EXISTS(
            SELECT 1 FROM journal_headers
            WHERE workspace_id = {ws_id}
              AND idempotency_key = 'demo-ph-2025-11-18-elec'
        )"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false);

    let prev_closed_through: Option<Date> =
        db::query!("SELECT books_closed_through FROM workspaces WHERE id = {ws_id}")
            .scalar()
            .await?
            .flatten();

    if !has_hist_subcat {
        let reopened_for_seed = prev_closed_through.is_some_and(|dt| dt >= d(2025, 11, 18).unwrap_or(dt));
        if reopened_for_seed {
            PeriodCloseService::reopen_period(ws_id, None, "Seed historical utility sub-category activity", owner_id)
                .await?;
        }
        let historical_subcat_entries: &[(&str, Date, Uuid, &str, &str, &str, Uuid)] = &[
            (
                "demo-ph-2025-11-18-elec",
                d(2025, 11, 18)?,
                elec_id,
                "November 2025 Meralco commercial power accrual",
                "UTIL-2025-11A",
                "14200.00",
                dim_ops,
            ),
            (
                "demo-ph-2025-11-22-telecom",
                d(2025, 11, 22)?,
                telecom_id,
                "November 2025 PLDT enterprise fiber accrual",
                "UTIL-2025-11B",
                "9800.00",
                dim_sales,
            ),
            (
                "demo-ph-2025-12-19-elec",
                d(2025, 12, 19)?,
                elec_id,
                "December 2025 Meralco peak-season power accrual",
                "UTIL-2025-12A",
                "16400.00",
                dim_ops,
            ),
            (
                "demo-ph-2025-12-23-telecom",
                d(2025, 12, 23)?,
                telecom_id,
                "December 2025 PLDT fiber & SIP trunk accrual",
                "UTIL-2025-12B",
                "10500.00",
                dim_sales,
            ),
            (
                "demo-ph-2026-07-15-elec",
                d(2026, 7, 15)?,
                elec_id,
                "July 2026 Meralco power accrual",
                "UTIL-2026-07A",
                "15100.00",
                dim_ops,
            ),
            (
                "demo-ph-2026-08-15-telecom",
                d(2026, 8, 15)?,
                telecom_id,
                "August 2026 PLDT fiber & backup line accrual",
                "UTIL-2026-08B",
                "11200.00",
                dim_sales,
            ),
            (
                "demo-ph-2026-09-16-elec",
                d(2026, 9, 16)?,
                elec_id,
                "September 2026 Meralco power accrual",
                "UTIL-2026-09A",
                "15850.00",
                dim_ops,
            ),
        ];

        for &(key, entry_date, expense_id, desc, reference, amt, dept_id) in historical_subcat_entries {
            ctx.seed_journal(
                key,
                entry_date,
                TransactionKind::Journal,
                desc,
                Some(reference),
                "PHP",
                None,
                Some(meralco),
                vec![
                    JournalLineInput {
                        account_id: expense_id,
                        description: Some(desc.to_string()),
                        debit: dec(amt)?,
                        credit: Decimal::from(0),
                        party_id: Some(meralco),
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                    JournalLineInput {
                        account_id: ap_id,
                        description: Some(format!("AP accrual — {desc}")),
                        debit: Decimal::from(0),
                        credit: dec(amt)?,
                        party_id: Some(meralco),
                        tax_code_id: None,
                        dimension_id: Some(dept_id),
                    },
                ],
                true,
            )
            .await?;
        }
    }

    ensure_period_closed(ws_id, d(2026, 10, 31)?, owner_id).await?;

    // --- November 2026 (open period, in-progress reconciliation) ---
    let nov_retainer = ctx
        .seed_journal(
            "demo-ph-2026-11-08-retainer",
            d(2026, 11, 8)?,
            TransactionKind::PayIn,
            "November consulting retainer (12% Output VAT)",
            Some("SI-2026-1102"),
            "PHP",
            None,
            Some(bgc_tech),
            vec![
                ctx.line("10200", "224000.00", "0", None, Some(bgc_tech), None, Some(dim_sales))?,
                ctx.line("40200", "0", "200000.00", None, Some(bgc_tech), None, Some(dim_sales))?,
                ctx.line(
                    "21100",
                    "0",
                    "24000.00",
                    Some("12% Output VAT"),
                    Some(bgc_tech),
                    Some("VAT-12"),
                    Some(dim_sales),
                )?,
            ],
            true,
        )
        .await?;

    let nov_rent = ctx
        .seed_journal(
            "demo-ph-2026-11-15-rent",
            d(2026, 11, 15)?,
            TransactionKind::PayOut,
            "November office rent (12% Input VAT, 5% EWT WC100)",
            Some("OR-2026-4519"),
            "PHP",
            None,
            Some(makati_prop),
            vec![
                ctx.line("60200", "40000.00", "0", None, Some(makati_prop), None, Some(dim_ops))?,
                ctx.line(
                    "12000",
                    "4800.00",
                    "0",
                    Some("12% Input VAT on rent"),
                    Some(makati_prop),
                    Some("VAT-12"),
                    Some(dim_ops),
                )?,
                ctx.line(
                    "21200",
                    "0",
                    "2000.00",
                    Some("5% EWT WC100"),
                    Some(makati_prop),
                    Some("EWT-WC100"),
                    Some(dim_ops),
                )?,
                ctx.line("10200", "0", "42800.00", None, Some(makati_prop), None, Some(dim_ops))?,
            ],
            true,
        )
        .await?;

    let _nov_cpa = ctx
        .seed_journal(
            "demo-ph-2026-11-22-cpa",
            d(2026, 11, 22)?,
            TransactionKind::PayOut,
            "Bookkeeping & tax advisory fee (12% Input VAT, 5% EWT WI010)",
            Some("OR-2026-8821"),
            "PHP",
            None,
            Some(reyes_cpa),
            vec![
                ctx.line("60300", "30000.00", "0", None, Some(reyes_cpa), None, Some(dim_ops))?,
                ctx.line(
                    "12000",
                    "3600.00",
                    "0",
                    Some("12% Input VAT on advisory"),
                    Some(reyes_cpa),
                    Some("VAT-12"),
                    Some(dim_ops),
                )?,
                ctx.line(
                    "21200",
                    "0",
                    "1500.00",
                    Some("5% EWT WI010"),
                    Some(reyes_cpa),
                    Some("EWT-WI010"),
                    Some(dim_ops),
                )?,
                ctx.line("10200", "0", "32100.00", None, Some(reyes_cpa), None, Some(dim_ops))?,
            ],
            true,
        )
        .await?;

    // --- November 2026 (22 realistic BPI Checking transactions -> 4-page bank statement) ---
    let mut nov_stmt_lines: Vec<(StatementLineInput, Option<Uuid>)> = Vec::with_capacity(22);

    // Helper for simple VAT-12 sales/service receipts into BPI Checking
    type VatSaleSeed<'a> = (
        &'a str,
        i8,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        Uuid,
        bool,
    );
    let nov_vat_sales: &[VatSaleSeed<'_>] = &[
        (
            "demo-ph-2026-11-02-sales",
            2,
            "Wholesale merchandise delivery (12% Output VAT)",
            "SI-2026-1101",
            "40100",
            "80000.00",
            "9600.00",
            "PESONet Credit — Ayala Retail Group Inc.",
            ayala,
            true,
        ),
        (
            "demo-ph-2026-11-11-sales",
            11,
            "Wholesale merchandise delivery — Batch 2 (12% Output VAT)",
            "SI-2026-1104",
            "40100",
            "60000.00",
            "7200.00",
            "PESONet Credit — Ayala Retail Group Inc.",
            ayala,
            true,
        ),
        (
            "demo-ph-2026-11-17-service",
            17,
            "Systems integration milestone billing (12% Output VAT)",
            "SI-2026-1108",
            "40200",
            "100000.00",
            "12000.00",
            "PESONet Credit — BGC Tech Solutions Corp.",
            bgc_tech,
            true,
        ),
        (
            "demo-ph-2026-11-20-sales",
            20,
            "Wholesale restock delivery (12% Output VAT)",
            "SI-2026-1111",
            "40100",
            "50000.00",
            "6000.00",
            "PESONet Credit — Ayala Retail Group Inc.",
            ayala,
            true,
        ),
        (
            "demo-ph-2026-11-25-sales",
            25,
            "Late-November wholesale order (12% Output VAT)",
            "SI-2026-1115",
            "40100",
            "70000.00",
            "8400.00",
            "PESONet Credit — Ayala Retail Group Inc.",
            ayala,
            true,
        ),
        (
            "demo-ph-2026-11-30-service",
            30,
            "Month-end managed support retainer (12% Output VAT)",
            "SI-2026-1120",
            "40200",
            "85000.00",
            "10200.00",
            "PESONet Credit — BGC Tech Solutions Corp.",
            bgc_tech,
            false,
        ),
    ];

    for (key, day, desc, ref_no, rev_acct, net_s, vat_s, stmt_desc, party_id, matched) in nov_vat_sales {
        let gross = dec(net_s)? + dec(vat_s)?;
        let gross_s = gross.to_string();
        let j = ctx
            .seed_journal(
                key,
                d(2026, 11, *day)?,
                TransactionKind::PayIn,
                desc,
                Some(ref_no),
                "PHP",
                None,
                Some(*party_id),
                vec![
                    ctx.line("10200", &gross_s, "0", None, Some(*party_id), None, Some(dim_sales))?,
                    ctx.line(rev_acct, "0", net_s, None, Some(*party_id), None, Some(dim_sales))?,
                    ctx.line(
                        "21100",
                        "0",
                        vat_s,
                        Some("12% Output VAT"),
                        Some(*party_id),
                        Some("VAT-12"),
                        Some(dim_sales),
                    )?,
                ],
                true,
            )
            .await?;
        nov_stmt_lines.push((
            StatementLineInput {
                transaction_date: d(2026, 11, *day)?,
                description: (*stmt_desc).to_string(),
                reference: Some((*ref_no).to_string()),
                amount: gross,
                external_id: Some(format!("bpi-202611-{day:02}-in")),
                bbox: None,
                page: None,
            },
            if *matched {
                Some(find_line_id(&j, bank_acct_id)?)
            } else {
                None
            },
        ));
    }

    // Helper for VAT-12 operating/COGS expenses paid via BPI Checking
    type VatExpenseSeed<'a> = (
        &'a str,
        i8,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        bool,
        Option<Uuid>,
    );
    let nov_vat_expenses: &[VatExpenseSeed<'_>] = &[
        (
            "demo-ph-2026-11-03-meralco",
            3,
            "November commercial electricity bill (12% Input VAT)",
            "OR-MER-1103",
            "60400",
            "15000.00",
            "1800.00",
            "Bills Payment — Meralco Commercial",
            true,
            Some(meralco),
        ),
        (
            "demo-ph-2026-11-04-cogs",
            4,
            "Inventory purchase — Batch 1 (12% Input VAT)",
            "SI-MMD-4410",
            "50100",
            "50000.00",
            "6000.00",
            "InstaPay — Metro Manila Distributors",
            true,
            Some(metro_dist),
        ),
        (
            "demo-ph-2026-11-06-pldt",
            6,
            "PLDT Enterprise dedicated fiber internet (12% Input VAT)",
            "OR-PLDT-1106",
            "60400",
            "11000.00",
            "1320.00",
            "Auto-Debit — PLDT Enterprise Fiber",
            false,
            Some(meralco),
        ),
        (
            "demo-ph-2026-11-10-lbc",
            10,
            "Provincial freight & courier dispatch (12% Input VAT)",
            "OR-LBC-8812",
            "50100",
            "8000.00",
            "960.00",
            "InstaPay — LBC Express Logistics",
            true,
            Some(lbc_express),
        ),
        (
            "demo-ph-2026-11-12-supplies",
            12,
            "Office stationery & printer toners (12% Input VAT)",
            "OR-OW-3319",
            "60100",
            "10000.00",
            "1200.00",
            "BPI Online — Office Warehouse Supplies",
            true,
            Some(office_warehouse),
        ),
        (
            "demo-ph-2026-11-18-cogs",
            18,
            "Inventory purchase — Batch 2 (12% Input VAT)",
            "SI-MMD-4488",
            "50100",
            "40000.00",
            "4800.00",
            "InstaPay — Metro Manila Distributors",
            true,
            Some(metro_dist),
        ),
        (
            "demo-ph-2026-11-19-globe",
            19,
            "Globe Business mobile plans (12% Input VAT)",
            "OR-GLB-1119",
            "60400",
            "5000.00",
            "600.00",
            "Auto-Debit — Globe Business Mobile",
            true,
            Some(globe),
        ),
        (
            "demo-ph-2026-11-23-lbc",
            23,
            "Metro Manila courier & warehouse delivery (12% Input VAT)",
            "OR-LBC-8904",
            "50100",
            "9000.00",
            "1080.00",
            "BPI Online — LBC Express Logistics",
            true,
            Some(lbc_express),
        ),
        (
            "demo-ph-2026-11-26-cogs",
            26,
            "Inventory restock — Batch 3 (12% Input VAT)",
            "SI-MMD-4520",
            "50100",
            "20000.00",
            "2400.00",
            "InstaPay — Metro Manila Distributors",
            true,
            Some(metro_dist),
        ),
        (
            "demo-ph-2026-11-27-saas",
            27,
            "Cloud hosting & workspace software renewals (12% Input VAT)",
            "OR-CLD-1127",
            "60400",
            "6000.00",
            "720.00",
            "BPI Online — Cloud & SaaS Subscriptions",
            false,
            Some(aws_cloud),
        ),
    ];

    for (key, day, desc, ref_no, exp_acct, net_s, vat_s, stmt_desc, matched, vendor_party) in nov_vat_expenses {
        let gross = dec(net_s)? + dec(vat_s)?;
        let gross_s = gross.to_string();
        let j = ctx
            .seed_journal(
                key,
                d(2026, 11, *day)?,
                TransactionKind::PayOut,
                desc,
                Some(ref_no),
                "PHP",
                None,
                *vendor_party,
                vec![
                    ctx.line(exp_acct, net_s, "0", None, *vendor_party, None, Some(dim_ops))?,
                    ctx.line(
                        "12000",
                        vat_s,
                        "0",
                        Some("12% Input VAT"),
                        *vendor_party,
                        Some("VAT-12"),
                        Some(dim_ops),
                    )?,
                    ctx.line("10200", "0", &gross_s, None, *vendor_party, None, Some(dim_ops))?,
                ],
                true,
            )
            .await?;
        nov_stmt_lines.push((
            StatementLineInput {
                transaction_date: d(2026, 11, *day)?,
                description: (*stmt_desc).to_string(),
                reference: Some((*ref_no).to_string()),
                amount: -gross,
                external_id: Some(format!("bpi-202611-{day:02}-out")),
                bbox: None,
                page: None,
            },
            if *matched {
                Some(find_line_id(&j, bank_acct_id)?)
            } else {
                None
            },
        ));
    }

    // Petty cash replenishment & bi-monthly payroll batches
    let nov_petty = ctx
        .seed_journal(
            "demo-ph-2026-11-13-petty",
            d(2026, 11, 13)?,
            TransactionKind::Transfer,
            "November petty cash replenishment from BPI checking",
            Some("TRF-2026-1113"),
            "PHP",
            None,
            Some(petty_custodian),
            vec![
                ctx.line(
                    "10100",
                    "15000.00",
                    "0",
                    None,
                    Some(petty_custodian),
                    None,
                    Some(dim_ops),
                )?,
                ctx.line(
                    "10200",
                    "0",
                    "15000.00",
                    None,
                    Some(petty_custodian),
                    None,
                    Some(dim_ops),
                )?,
            ],
            true,
        )
        .await?;
    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 13)?,
            description: "Cash Withdrawal — Petty Cash Replenishment".to_string(),
            reference: Some("TRF-2026-1113".to_string()),
            amount: dec("-15000.00")?,
            external_id: Some("bpi-202611-13-trf".to_string()),
            bbox: None,
            page: None,
        },
        Some(find_line_id(&nov_petty, bank_acct_id)?),
    ));

    let _nov_payroll_1 = ctx
        .seed_journal(
            "demo-ph-2026-11-14-payroll",
            d(2026, 11, 14)?,
            TransactionKind::PayOut,
            "Mid-month staff payroll disbursement (Nov 1–15)",
            Some("PR-2026-11A"),
            "PHP",
            None,
            Some(payroll_staff),
            vec![
                ctx.line("60100", "85000.00", "0", None, Some(payroll_staff), None, Some(dim_ops))?,
                ctx.line("10200", "0", "85000.00", None, Some(payroll_staff), None, Some(dim_ops))?,
            ],
            true,
        )
        .await?;
    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 14)?,
            description: "BPI BizLink — Mid-Month Payroll Batch".to_string(),
            reference: Some("PR-2026-11A".to_string()),
            amount: dec("-85000.00")?,
            external_id: Some("bpi-202611-14-pay".to_string()),
            bbox: None,
            page: None,
        },
        None,
    ));

    let nov_payroll_2 = ctx
        .seed_journal(
            "demo-ph-2026-11-28-payroll",
            d(2026, 11, 28)?,
            TransactionKind::PayOut,
            "Month-end staff payroll disbursement (Nov 16–30)",
            Some("PR-2026-11B"),
            "PHP",
            None,
            Some(payroll_staff),
            vec![
                ctx.line("60100", "85000.00", "0", None, Some(payroll_staff), None, Some(dim_ops))?,
                ctx.line("10200", "0", "85000.00", None, Some(payroll_staff), None, Some(dim_ops))?,
            ],
            true,
        )
        .await?;
    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 28)?,
            description: "BPI BizLink — Month-End Payroll Batch".to_string(),
            reference: Some("PR-2026-11B".to_string()),
            amount: dec("-85000.00")?,
            external_id: Some("bpi-202611-28-pay".to_string()),
            bbox: None,
            page: None,
        },
        Some(find_line_id(&nov_payroll_2, bank_acct_id)?),
    ));

    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 8)?,
            description: "PESONet Credit — BGC Tech Solutions Corp.".to_string(),
            reference: Some("SI-2026-1102".to_string()),
            amount: dec("224000.00")?,
            external_id: Some("bpi-202611-01".to_string()),
            bbox: None,
            page: None,
        },
        Some(find_line_id(&nov_retainer, bank_acct_id)?),
    ));
    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 15)?,
            description: "Check #00118 — Makati Prime Properties".to_string(),
            reference: Some("OR-2026-4519".to_string()),
            amount: dec("-42800.00")?,
            external_id: Some("bpi-202611-02".to_string()),
            bbox: None,
            page: None,
        },
        Some(find_line_id(&nov_rent, bank_acct_id)?),
    ));
    nov_stmt_lines.push((
        StatementLineInput {
            transaction_date: d(2026, 11, 22)?,
            description: "InstaPay — Reyes & Santos CPA Firm".to_string(),
            reference: Some("OR-2026-8821".to_string()),
            amount: dec("-32100.00")?,
            external_id: Some("bpi-202611-03".to_string()),
            bbox: None,
            page: None,
        },
        None,
    ));

    nov_stmt_lines.sort_by_key(|(line, _)| (line.transaction_date, line.external_id.clone()));
    let nov_opening = dec("686900.00")?;
    let nov_ending = nov_stmt_lines
        .iter()
        .fold(nov_opening.clone(), |acc, (l, _)| acc + l.amount.clone());

    // November BPI reconciliation — in progress (17 of 22 statement lines matched across 4 pages)
    ensure_reconciliation_with_matches(
        ws_id,
        owner_id,
        bpi_fa_id,
        d(2026, 11, 1)?,
        d(2026, 11, 30)?,
        nov_opening,
        nov_ending,
        nov_stmt_lines,
        false,
    )
    .await?;

    // --- December 2026 (current MTD — populates Dashboard, Reports, and BIR Tax Summary) ---
    ctx.seed_journal(
        "demo-ph-2026-12-01-usd-export",
        d(2026, 12, 1)?,
        TransactionKind::PayIn,
        "Export consulting invoice collected in USD",
        Some("INV-US-118"),
        "USD",
        Some("58.50000000"),
        Some(pacific_cloud),
        vec![
            ctx.line(
                "10200",
                "1000.00",
                "0",
                None,
                Some(pacific_cloud),
                None,
                Some(dim_sales),
            )?,
            ctx.line(
                "40200",
                "0",
                "1000.00",
                None,
                Some(pacific_cloud),
                None,
                Some(dim_sales),
            )?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-ph-2026-12-02-sales",
        d(2026, 12, 2)?,
        TransactionKind::PayIn,
        "December wholesale vatable sales (12% Output VAT)",
        Some("SI-2026-1201"),
        "PHP",
        None,
        Some(ayala),
        vec![
            ctx.line("10200", "134400.00", "0", None, Some(ayala), None, Some(dim_sales))?,
            ctx.line("40100", "0", "120000.00", None, Some(ayala), None, Some(dim_sales))?,
            ctx.line(
                "21100",
                "0",
                "14400.00",
                Some("12% Output VAT"),
                Some(ayala),
                Some("VAT-12"),
                Some(dim_sales),
            )?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-ph-2026-12-03-rent",
        d(2026, 12, 3)?,
        TransactionKind::PayOut,
        "December office rent (12% Input VAT, 5% EWT WC100)",
        Some("OR-2026-4602"),
        "PHP",
        None,
        Some(makati_prop),
        vec![
            ctx.line("60200", "40000.00", "0", None, Some(makati_prop), None, Some(dim_ops))?,
            ctx.line(
                "12000",
                "4800.00",
                "0",
                Some("12% Input VAT on rent"),
                Some(makati_prop),
                Some("VAT-12"),
                Some(dim_ops),
            )?,
            ctx.line(
                "21200",
                "0",
                "2000.00",
                Some("5% EWT WC100"),
                Some(makati_prop),
                Some("EWT-WC100"),
                Some(dim_ops),
            )?,
            ctx.line("10200", "0", "42800.00", None, Some(makati_prop), None, Some(dim_ops))?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-ph-2026-12-04-audit",
        d(2026, 12, 4)?,
        TransactionKind::PayOut,
        "Year-end audit prep fee (12% Input VAT, 5% EWT WI010)",
        Some("OR-2026-8904"),
        "PHP",
        None,
        Some(reyes_cpa),
        vec![
            ctx.line("60300", "25000.00", "0", None, Some(reyes_cpa), None, Some(dim_ops))?,
            ctx.line(
                "12000",
                "3000.00",
                "0",
                Some("12% Input VAT on audit prep"),
                Some(reyes_cpa),
                Some("VAT-12"),
                Some(dim_ops),
            )?,
            ctx.line(
                "21200",
                "0",
                "1250.00",
                Some("5% EWT WI010"),
                Some(reyes_cpa),
                Some("EWT-WI010"),
                Some(dim_ops),
            )?,
            ctx.line("10200", "0", "26750.00", None, Some(reyes_cpa), None, Some(dim_ops))?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-ph-2026-12-05-utilities",
        d(2026, 12, 5)?,
        TransactionKind::PayOut,
        "December office utilities & fiber internet (12% Input VAT)",
        Some("UTL-2026-12"),
        "PHP",
        None,
        Some(meralco),
        vec![
            ctx.line("60400", "15000.00", "0", None, Some(meralco), None, Some(dim_ops))?,
            ctx.line(
                "12000",
                "1800.00",
                "0",
                Some("12% Input VAT on utilities"),
                Some(meralco),
                Some("VAT-12"),
                Some(dim_ops),
            )?,
            ctx.line("10200", "0", "16800.00", None, Some(meralco), None, Some(dim_ops))?,
        ],
        true,
    )
    .await?;

    // Sub-category activity in open period (Nov 2026) + one amended entry + sample category comments
    ctx.seed_journal(
        "demo-ph-2026-11-17-elec-accrual",
        d(2026, 11, 17)?,
        TransactionKind::Journal,
        "November 2026 Meralco commercial power accrual",
        Some("UTIL-2026-11A"),
        "PHP",
        None,
        Some(meralco),
        vec![
            JournalLineInput {
                account_id: elec_id,
                description: Some("Manila HQ power consumption".to_string()),
                debit: dec("17250.00")?,
                credit: Decimal::from(0),
                party_id: Some(meralco),
                tax_code_id: None,
                dimension_id: Some(dim_ops),
            },
            JournalLineInput {
                account_id: ap_id,
                description: Some("AP accrual — Meralco".to_string()),
                debit: Decimal::from(0),
                credit: dec("17250.00")?,
                party_id: Some(meralco),
                tax_code_id: None,
                dimension_id: Some(dim_ops),
            },
        ],
        true,
    )
    .await?;

    let telecom_orig = ctx
        .seed_journal(
            "demo-ph-2026-11-19-telecom-orig",
            d(2026, 11, 19)?,
            TransactionKind::Journal,
            "November 2026 PLDT enterprise fiber accrual (initial estimate)",
            Some("UTIL-2026-11B"),
            "PHP",
            None,
            Some(meralco),
            vec![
                JournalLineInput {
                    account_id: telecom_id,
                    description: Some("PLDT enterprise fiber initial estimate".to_string()),
                    debit: dec("9500.00")?,
                    credit: Decimal::from(0),
                    party_id: Some(meralco),
                    tax_code_id: None,
                    dimension_id: Some(dim_sales),
                },
                JournalLineInput {
                    account_id: ap_id,
                    description: Some("AP accrual — PLDT".to_string()),
                    debit: Decimal::from(0),
                    credit: dec("9500.00")?,
                    party_id: Some(meralco),
                    tax_code_id: None,
                    dimension_id: Some(dim_sales),
                },
            ],
            true,
        )
        .await?;

    let revised_exists: bool = db::query!(
        "SELECT EXISTS(
             SELECT 1 FROM journal_headers
             WHERE workspace_id = {ws_id}
               AND reference = 'UTIL-2026-11B-REV'
         )"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false);

    if !revised_exists
        && telecom_orig.header.reversed_by_journal_id.is_none()
        && telecom_orig.header.reverses_journal_id.is_none()
    {
        JournalService::amend_journal(
            ws_id,
            "PHP",
            owner_id,
            telecom_orig.header.id,
            AmendJournalInput {
                amendment_date: d(2026, 11, 19)?,
                reason: "Adjusted to final PLDT enterprise fiber billing tier".to_string(),
                replacement: Some(CreateJournalInput {
                    entry_date: d(2026, 11, 19)?,
                    transaction_type: TransactionKind::Journal,
                    description: "November 2026 PLDT enterprise fiber accrual (revised)".to_string(),
                    reference: Some("UTIL-2026-11B-REV".to_string()),
                    currency_code: "PHP".to_string(),
                    exchange_rate: None,
                    party_id: Some(meralco),
                    idempotency_key: Some("demo-ph-2026-11-19-telecom-rev".to_string()),
                    lines: vec![
                        JournalLineInput {
                            account_id: telecom_id,
                            description: Some("PLDT enterprise fiber revised billing".to_string()),
                            debit: dec("10200.00")?,
                            credit: Decimal::from(0),
                            party_id: Some(meralco),
                            tax_code_id: None,
                            dimension_id: Some(dim_sales),
                        },
                        JournalLineInput {
                            account_id: ap_id,
                            description: Some("AP accrual — PLDT revised".to_string()),
                            debit: Decimal::from(0),
                            credit: dec("10200.00")?,
                            party_id: Some(meralco),
                            tax_code_id: None,
                            dimension_id: Some(dim_sales),
                        },
                    ],
                }),
            },
        )
        .await?;
    }

    let existing_comments = AccountCommentService::list(ws_id, utilities_parent_id).await?;
    if existing_comments.is_empty() {
        AccountCommentService::create(
            ws_id,
            utilities_parent_id,
            owner_id,
            "Split power (60410) and fiber telecom (60420) so Operations and Commercial & Sales costs roll up cleanly."
                .to_string(),
        )
        .await?;
        AccountCommentService::create(
            ws_id,
            utilities_parent_id,
            owner_id,
            "Nov 2026 PLDT accrual was amended to PHP 10,200.00 after the enterprise fiber tier upgrade.".to_string(),
        )
        .await?;
    }

    // One draft journal awaiting review
    ctx.seed_journal(
        "demo-ph-2026-12-06-draft-accrual",
        d(2026, 12, 6)?,
        TransactionKind::Journal,
        "Q4 office supplies & software accrual (awaiting review)",
        Some("ACC-2026-Q4"),
        "PHP",
        None,
        Some(meralco),
        vec![
            ctx.line("60100", "18500.00", "0", None, Some(meralco), None, Some(dim_ops))?,
            ctx.line("20100", "0", "18500.00", None, Some(meralco), None, Some(dim_ops))?,
        ],
        false,
    )
    .await?;

    Ok(())
}

async fn seed_pacific_digital(ws_id: Uuid, owner_id: i64) -> laravel::Result<()> {
    apply_coa_preset(ws_id, "USD", CoaPreset::GeneralSmallBusiness).await?;

    ExchangeRateService::upsert_rate(ws_id, "PHP", "USD", dec("0.01730000")?, d(2026, 10, 1)?, "manual").await?;
    ExchangeRateService::upsert_rate(ws_id, "PHP", "USD", dec("0.01720000")?, d(2026, 11, 1)?, "manual").await?;
    ExchangeRateService::upsert_rate(ws_id, "PHP", "USD", dec("0.01710000")?, d(2026, 12, 1)?, "manual").await?;

    let ctx = SeedContext::load(ws_id, "USD", owner_id).await?;

    let northstar = ensure_party(
        ws_id,
        "Northstar Enterprise Inc.",
        "customer",
        Some("94-3829104"),
        Some("ap@northstarent.com"),
    )
    .await?;
    let summit = ensure_party(
        ws_id,
        "Summit SaaS Partners",
        "customer",
        Some("81-4492011"),
        Some("finance@summitsaas.io"),
    )
    .await?;
    let aws = ensure_party(
        ws_id,
        "AWS Cloud Services",
        "vendor",
        Some("91-1646860"),
        Some("billing@aws.amazon.com"),
    )
    .await?;
    let manila_eng = ensure_party(
        ws_id,
        "Manila Engineering Contractors",
        "vendor",
        None,
        Some("invoices@manilaeng.ph"),
    )
    .await?;

    let us_founder = ensure_party(
        ws_id,
        "Pacific Digital Founders",
        "other",
        None,
        Some("founders@pacificdigital.example"),
    )
    .await?;

    let dim_eng = ensure_dimension(ws_id, "department", "ENG", "Engineering").await?;
    let dim_gtm = ensure_dimension(ws_id, "department", "GTM", "Go-To-Market").await?;

    let bank_acct_id = ctx.acct("10200")?;
    let cash_acct_id = ctx.acct("10100")?;
    let mercury_fa_id = ensure_financial_account(
        ws_id,
        "USD",
        CreateFinancialAccountInput {
            account_id: bank_acct_id,
            name: "Mercury Operating Checking".to_string(),
            institution_name: Some("Mercury Bank".to_string()),
            account_mask: Some("7740".to_string()),
            account_kind: "bank".to_string(),
            currency_code: Some("USD".to_string()),
        },
    )
    .await?;
    let _cash_fa_id = ensure_financial_account(
        ws_id,
        "USD",
        CreateFinancialAccountInput {
            account_id: cash_acct_id,
            name: "SF Office Petty Cash".to_string(),
            institution_name: Some("San Francisco HQ".to_string()),
            account_mask: Some("0002".to_string()),
            account_kind: "cash".to_string(),
            currency_code: Some("USD".to_string()),
        },
    )
    .await?;

    // --- October 2026 (closed period after reconciliation) ---
    let oct_cap = ctx
        .seed_journal(
            "demo-us-2026-10-01-capital",
            d(2026, 10, 1)?,
            TransactionKind::Journal,
            "Founder capital contribution",
            Some("CAP-US-01"),
            "USD",
            None,
            Some(us_founder),
            vec![
                ctx.line("10200", "25000.00", "0", None, Some(us_founder), None, Some(dim_gtm))?,
                ctx.line("30100", "0", "25000.00", None, Some(us_founder), None, Some(dim_gtm))?,
            ],
            true,
        )
        .await?;

    let oct_sub = ctx
        .seed_journal(
            "demo-us-2026-10-10-saas",
            d(2026, 10, 10)?,
            TransactionKind::PayIn,
            "October Enterprise SaaS subscription",
            Some("INV-2026-1010"),
            "USD",
            None,
            Some(northstar),
            vec![
                ctx.line("10200", "8500.00", "0", None, Some(northstar), None, Some(dim_gtm))?,
                ctx.line("40100", "0", "8500.00", None, Some(northstar), None, Some(dim_gtm))?,
            ],
            true,
        )
        .await?;

    let oct_aws = ctx
        .seed_journal(
            "demo-us-2026-10-20-aws",
            d(2026, 10, 20)?,
            TransactionKind::PayOut,
            "October AWS cloud infrastructure",
            Some("AWS-2026-10"),
            "USD",
            None,
            Some(aws),
            vec![
                ctx.line("60100", "2100.00", "0", None, Some(aws), None, Some(dim_eng))?,
                ctx.line("10200", "0", "2100.00", None, Some(aws), None, Some(dim_eng))?,
            ],
            true,
        )
        .await?;

    ensure_reconciliation_with_matches(
        ws_id,
        owner_id,
        mercury_fa_id,
        d(2026, 10, 1)?,
        d(2026, 10, 31)?,
        dec("0.00")?,
        dec("31400.00")?,
        vec![
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 1)?,
                    description: "Mercury Wire — Founder capital".to_string(),
                    reference: Some("CAP-US-01".to_string()),
                    amount: dec("25000.00")?,
                    external_id: Some("merc-202610-01".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_cap, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 10)?,
                    description: "ACH Credit — Northstar Enterprise Inc.".to_string(),
                    reference: Some("INV-2026-1010".to_string()),
                    amount: dec("8500.00")?,
                    external_id: Some("merc-202610-02".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_sub, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 10, 20)?,
                    description: "ACH Debit — Amazon Web Services".to_string(),
                    reference: Some("AWS-2026-10".to_string()),
                    amount: dec("-2100.00")?,
                    external_id: Some("merc-202610-03".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&oct_aws, bank_acct_id)?),
            ),
        ],
        true,
    )
    .await?;

    ensure_period_closed(ws_id, d(2026, 10, 31)?, owner_id).await?;

    // --- November 2026 (open period, in-progress reconciliation) ---
    let nov_sub = ctx
        .seed_journal(
            "demo-us-2026-11-05-summit",
            d(2026, 11, 5)?,
            TransactionKind::PayIn,
            "November annual plan payment",
            Some("INV-2026-1105"),
            "USD",
            None,
            Some(summit),
            vec![
                ctx.line("10200", "12000.00", "0", None, Some(summit), None, Some(dim_gtm))?,
                ctx.line("40100", "0", "12000.00", None, Some(summit), None, Some(dim_gtm))?,
            ],
            true,
        )
        .await?;

    let nov_php = ctx
        .seed_journal(
            "demo-us-2026-11-18-php-contractor",
            d(2026, 11, 18)?,
            TransactionKind::PayOut,
            "Offshore engineering retainer paid in PHP",
            Some("PH-RET-11"),
            "PHP",
            Some("0.01720000"),
            Some(manila_eng),
            vec![
                ctx.line("60300", "150000.00", "0", None, Some(manila_eng), None, Some(dim_eng))?,
                ctx.line("10200", "0", "150000.00", None, Some(manila_eng), None, Some(dim_eng))?,
            ],
            true,
        )
        .await?;

    let _nov_aws = ctx
        .seed_journal(
            "demo-us-2026-11-25-aws",
            d(2026, 11, 25)?,
            TransactionKind::PayOut,
            "November AWS cloud infrastructure",
            Some("AWS-2026-11"),
            "USD",
            None,
            Some(aws),
            vec![
                ctx.line("60100", "2350.00", "0", None, Some(aws), None, Some(dim_eng))?,
                ctx.line("10200", "0", "2350.00", None, Some(aws), None, Some(dim_eng))?,
            ],
            true,
        )
        .await?;

    ensure_reconciliation_with_matches(
        ws_id,
        owner_id,
        mercury_fa_id,
        d(2026, 11, 1)?,
        d(2026, 11, 30)?,
        dec("31400.00")?,
        dec("38470.00")?,
        vec![
            (
                StatementLineInput {
                    transaction_date: d(2026, 11, 5)?,
                    description: "ACH Credit — Summit SaaS Partners".to_string(),
                    reference: Some("INV-2026-1105".to_string()),
                    amount: dec("12000.00")?,
                    external_id: Some("merc-202611-01".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&nov_sub, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 11, 18)?,
                    description: "FX Wire — Manila Engineering (PHP 150,000)".to_string(),
                    reference: Some("PH-RET-11".to_string()),
                    amount: dec("-2580.00")?,
                    external_id: Some("merc-202611-02".to_string()),
                    bbox: None,
                    page: None,
                },
                Some(find_line_id(&nov_php, bank_acct_id)?),
            ),
            (
                StatementLineInput {
                    transaction_date: d(2026, 11, 25)?,
                    description: "ACH Debit — Amazon Web Services".to_string(),
                    reference: Some("AWS-2026-11".to_string()),
                    amount: dec("-2350.00")?,
                    external_id: Some("merc-202611-03".to_string()),
                    bbox: None,
                    page: None,
                },
                None,
            ),
        ],
        false,
    )
    .await?;

    // --- December 2026 (current MTD) ---
    ctx.seed_journal(
        "demo-us-2026-12-01-saas",
        d(2026, 12, 1)?,
        TransactionKind::PayIn,
        "December Enterprise SaaS subscription",
        Some("INV-2026-1201"),
        "USD",
        None,
        Some(northstar),
        vec![
            ctx.line("10200", "9200.00", "0", None, Some(northstar), None, Some(dim_gtm))?,
            ctx.line("40100", "0", "9200.00", None, Some(northstar), None, Some(dim_gtm))?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-us-2026-12-03-aws",
        d(2026, 12, 3)?,
        TransactionKind::PayOut,
        "December cloud hosting & telemetry",
        Some("AWS-2026-12"),
        "USD",
        None,
        Some(aws),
        vec![
            ctx.line("60400", "1850.00", "0", None, Some(aws), None, Some(dim_eng))?,
            ctx.line("10200", "0", "1850.00", None, Some(aws), None, Some(dim_eng))?,
        ],
        true,
    )
    .await?;

    ctx.seed_journal(
        "demo-us-2026-12-04-php-sprint",
        d(2026, 12, 4)?,
        TransactionKind::PayOut,
        "December QA & frontend sprint paid in PHP",
        Some("PH-SPR-12"),
        "PHP",
        Some("0.01710000"),
        Some(manila_eng),
        vec![
            ctx.line("60300", "80000.00", "0", None, Some(manila_eng), None, Some(dim_eng))?,
            ctx.line("10200", "0", "80000.00", None, Some(manila_eng), None, Some(dim_eng))?,
        ],
        true,
    )
    .await?;

    // One draft journal awaiting review
    ctx.seed_journal(
        "demo-us-2026-12-05-draft-ri",
        d(2026, 12, 5)?,
        TransactionKind::Journal,
        "December reserved instance renewal accrual (awaiting review)",
        Some("AWS-RI-2026"),
        "USD",
        None,
        Some(aws),
        vec![
            ctx.line("60100", "3200.00", "0", None, Some(aws), None, Some(dim_eng))?,
            ctx.line("20100", "0", "3200.00", None, Some(aws), None, Some(dim_eng))?,
        ],
        false,
    )
    .await?;

    Ok(())
}

async fn ensure_party(
    workspace_id: Uuid,
    name: &str,
    party_type: &str,
    tax_id: Option<&str>,
    email: Option<&str>,
) -> laravel::Result<Uuid> {
    if let Some(id) = db::query!("SELECT id FROM parties WHERE workspace_id = {workspace_id} AND name = {name} LIMIT 1")
        .scalar::<Uuid>()
        .await?
    {
        return Ok(id);
    }

    let id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email)
         VALUES ({id}, {workspace_id}, {name}, {party_type}, {tax_id}, {email})"
    )
    .insert()
    .await?;

    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn ensure_child_account(
    workspace_id: Uuid,
    functional_currency: &str,
    parent_id: Uuid,
    account_number: &str,
    name: &str,
    account_type: &str,
    subtype: Option<&str>,
    description: Option<&str>,
) -> laravel::Result<Uuid> {
    if let Some(id) = db::query!(
        "SELECT id FROM accounts
         WHERE workspace_id = {workspace_id} AND account_number = {account_number}
         LIMIT 1"
    )
    .scalar::<Uuid>()
    .await?
    {
        return Ok(id);
    }

    let created = AccountService::create(
        workspace_id,
        functional_currency,
        CreateAccountInput {
            parent_id: Some(parent_id),
            account_number: account_number.to_string(),
            name: name.to_string(),
            account_type: account_type.to_string(),
            subtype: subtype.map(ToString::to_string),
            currency_code: Some(functional_currency.to_string()),
            description: description.map(ToString::to_string),
            bir_income_category: None,
            vat_classification: None,
            is_vat_exempt: false,
            default_atc_code: None,
        },
    )
    .await?;
    Ok(created.id)
}

async fn ensure_dimension(workspace_id: Uuid, dimension_type: &str, code: &str, name: &str) -> laravel::Result<Uuid> {
    if let Some(id) = db::query!(
        "SELECT id FROM dimensions
         WHERE workspace_id = {workspace_id} AND dimension_type = {dimension_type} AND code = {code}
         LIMIT 1"
    )
    .scalar::<Uuid>()
    .await?
    {
        return Ok(id);
    }

    let id = str::uuid();
    db::query!(
        "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
         VALUES ({id}, {workspace_id}, {dimension_type}, {code}, {name})"
    )
    .insert()
    .await?;

    Ok(id)
}

async fn ensure_financial_account(
    workspace_id: Uuid,
    functional_currency: &str,
    input: CreateFinancialAccountInput,
) -> laravel::Result<Uuid> {
    let name = input.name.clone();
    if let Some(id) =
        db::query!("SELECT id FROM financial_accounts WHERE workspace_id = {workspace_id} AND name = {name} LIMIT 1")
            .scalar::<Uuid>()
            .await?
    {
        return Ok(id);
    }

    let created = FinancialAccountService::create(workspace_id, functional_currency, input).await?;
    Ok(created.id)
}

#[allow(clippy::too_many_arguments)]
async fn ensure_reconciliation_with_matches(
    workspace_id: Uuid,
    actor_user_id: i64,
    financial_account_id: Uuid,
    statement_start_date: Date,
    statement_end_date: Date,
    beginning_balance: Decimal,
    statement_ending_balance: Decimal,
    lines_and_matches: Vec<(StatementLineInput, Option<Uuid>)>,
    finalize: bool,
) -> laravel::Result<Uuid> {
    #[derive(db::FromRow)]
    struct FaMeta {
        name: String,
        institution_name: Option<String>,
        account_mask: Option<String>,
        currency_code: String,
    }
    let fa_meta: FaMeta = db::query!(
        "SELECT name, institution_name, account_mask, currency_code
         FROM financial_accounts
         WHERE id = {financial_account_id} AND workspace_id = {workspace_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("Missing financial account for demo reconciliation"))?;

    let raw_lines: Vec<StatementLineInput> = lines_and_matches.iter().map(|(l, _)| l.clone()).collect();
    let (rendered_pages, line_boxes) = render_demo_statement_pages(
        fa_meta.institution_name.as_deref().unwrap_or(&fa_meta.name),
        &fa_meta.name,
        fa_meta.account_mask.as_deref().unwrap_or("0000"),
        &fa_meta.currency_code,
        statement_start_date,
        statement_end_date,
        &beginning_balance,
        &statement_ending_balance,
        &raw_lines,
    );

    #[derive(db::FromRow)]
    struct ExistingRecRow {
        id: Uuid,
        status: String,
    }
    if let Some(existing) = db::query!(
        "SELECT id, status FROM reconciliations
         WHERE workspace_id = {workspace_id}
           AND financial_account_id = {financial_account_id}
           AND statement_start_date = {statement_start_date}
           AND statement_end_date = {statement_end_date}
         LIMIT 1"
    )
    .select_one_as::<ExistingRecRow>()
    .await?
    {
        let existing_id = existing.id;
        let existing_line_count: i64 = db::query!(
            "SELECT COUNT(*)::bigint FROM statement_lines
             WHERE workspace_id = {workspace_id} AND reconciliation_id = {existing_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);

        if existing.status == "in_progress" && existing_line_count != raw_lines.len() as i64 {
            db::query!(
                "DELETE FROM reconciliation_matches
                 WHERE workspace_id = {workspace_id} AND reconciliation_id = {existing_id}"
            )
            .delete()
            .await?;
            db::query!(
                "DELETE FROM statement_lines
                 WHERE workspace_id = {workspace_id} AND reconciliation_id = {existing_id}"
            )
            .delete()
            .await?;
            db::query!(
                "DELETE FROM reconciliation_statement_pages
                 WHERE workspace_id = {workspace_id} AND reconciliation_id = {existing_id}"
            )
            .delete()
            .await?;
            db::query!(
                "UPDATE reconciliations
                 SET beginning_balance = {beginning_balance},
                     statement_ending_balance = {statement_ending_balance},
                     updated_at = now()
                 WHERE id = {existing_id} AND workspace_id = {workspace_id}"
            )
            .update()
            .await?;

            let stmt_inputs: Vec<StatementLineInput> = raw_lines
                .into_iter()
                .zip(line_boxes)
                .map(|(mut l, (bbox, page))| {
                    l.bbox = Some(bbox);
                    l.page = Some(page);
                    l
                })
                .collect();
            let inserted = ReconciliationService::add_statement_lines(workspace_id, existing_id, stmt_inputs).await?;
            for (stmt, (_, maybe_jl)) in inserted.iter().zip(lines_and_matches.iter()) {
                if let Some(jl_id) = maybe_jl {
                    ReconciliationService::match_statement_line(
                        workspace_id,
                        actor_user_id,
                        existing_id,
                        stmt.id,
                        vec![*jl_id],
                    )
                    .await?;
                }
            }
            for (page_idx, svg_bytes) in rendered_pages.into_iter().enumerate() {
                ReconciliationService::upsert_statement_page(
                    workspace_id,
                    existing_id,
                    page_idx as i32,
                    "image/svg+xml",
                    svg_bytes,
                )
                .await?;
            }
            return Ok(existing_id);
        }

        for (raw_line, (bbox, page)) in raw_lines.iter().zip(line_boxes.iter()) {
            let bbox_json = serde_json::json!(bbox);
            let page_val = *page;
            if let Some(ext_id) = raw_line.external_id.as_deref() {
                db::query!(
                    "UPDATE statement_lines
                     SET bbox = COALESCE(bbox, {bbox_json}),
                         page = COALESCE(page, {page_val}),
                         updated_at = now()
                     WHERE workspace_id = {workspace_id}
                       AND reconciliation_id = {existing_id}
                       AND external_id = {ext_id}
                       AND (bbox IS NULL OR page IS NULL)"
                )
                .update()
                .await?;
            }
        }
        for (page_idx, svg_bytes) in rendered_pages.into_iter().enumerate() {
            ReconciliationService::upsert_statement_page(
                workspace_id,
                existing_id,
                page_idx as i32,
                "image/svg+xml",
                svg_bytes,
            )
            .await?;
        }
        return Ok(existing_id);
    }

    let rec = ReconciliationService::create(
        workspace_id,
        CreateReconciliationInput {
            financial_account_id,
            statement_start_date,
            statement_end_date,
            beginning_balance: Some(beginning_balance),
            statement_ending_balance,
        },
    )
    .await?;

    let stmt_inputs: Vec<StatementLineInput> = raw_lines
        .into_iter()
        .zip(line_boxes)
        .map(|(mut l, (bbox, page))| {
            l.bbox = Some(bbox);
            l.page = Some(page);
            l
        })
        .collect();
    let inserted = ReconciliationService::add_statement_lines(workspace_id, rec.id, stmt_inputs).await?;

    for (page_idx, svg_bytes) in rendered_pages.into_iter().enumerate() {
        ReconciliationService::upsert_statement_page(workspace_id, rec.id, page_idx as i32, "image/svg+xml", svg_bytes)
            .await?;
    }

    for (stmt_line, (_, match_journal_line_id)) in inserted.iter().zip(lines_and_matches.iter()) {
        if let Some(jl_id) = match_journal_line_id {
            ReconciliationService::match_statement_line(
                workspace_id,
                actor_user_id,
                rec.id,
                stmt_line.id,
                vec![*jl_id],
            )
            .await?;
        }
    }

    if finalize {
        ReconciliationService::finalize(workspace_id, actor_user_id, rec.id).await?;
    }

    Ok(rec.id)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn fmt_money_svg(amount: &Decimal, currency_code: &str, signed: bool) -> String {
    let symbol = match currency_code {
        "PHP" => "PHP ",
        "USD" => "$",
        other => other,
    };
    let s = amount.to_string();
    let is_neg = s.starts_with('-');
    let unsigned = s.strip_prefix('-').unwrap_or(&s);
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => {
            let mut f2 = f.chars().take(2).collect::<String>();
            while f2.len() < 2 {
                f2.push('0');
            }
            (i, f2)
        }
        None => (unsigned, "00".to_string()),
    };
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let formatted_int: String = grouped.chars().rev().collect();
    let prefix = if is_neg {
        "-"
    } else if signed {
        "+"
    } else {
        ""
    };
    format!("{prefix}{symbol}{formatted_int}.{frac_part}")
}

type RenderedStatementPages = (Vec<Vec<u8>>, Vec<([i32; 4], i32)>);

#[allow(clippy::too_many_arguments)]
fn render_demo_statement_pages(
    institution_name: &str,
    account_name: &str,
    account_mask: &str,
    currency_code: &str,
    statement_start_date: Date,
    statement_end_date: Date,
    beginning_balance: &Decimal,
    statement_ending_balance: &Decimal,
    lines: &[StatementLineInput],
) -> RenderedStatementPages {
    let page_w = 1000_i32;
    let page_h = 1414_i32;

    let mut total_credits = Decimal::from(0_i64);
    let mut total_debits = Decimal::from(0_i64);
    let mut running = beginning_balance.clone();
    let mut running_balances = Vec::with_capacity(lines.len());
    for l in lines {
        if l.amount >= Decimal::from(0_i64) {
            total_credits += l.amount.clone();
        } else {
            total_debits += -l.amount.clone();
        }
        running += l.amount.clone();
        running_balances.push(running.clone());
    }

    let page_slices: Vec<(usize, usize)> = if lines.len() <= 5 {
        let split_at = if lines.len() >= 2 {
            lines.len().div_ceil(2)
        } else {
            lines.len()
        };
        if split_at < lines.len() {
            vec![(0, split_at), (split_at, lines.len())]
        } else {
            vec![(0, lines.len())]
        }
    } else {
        // Multi-page layout: 5 lines on page 1 (with header & balance summary), 6 lines per continuation page
        let mut slices = Vec::new();
        let page1_end = 5.min(lines.len());
        slices.push((0, page1_end));
        let mut idx = page1_end;
        while idx < lines.len() {
            let next_end = (idx + 6).min(lines.len());
            slices.push((idx, next_end));
            idx = next_end;
        }
        slices
    };
    let total_pages = page_slices.len();

    let mut pages_svg = Vec::with_capacity(total_pages);
    let mut boxes = vec![([0, 0, 0, 0], 0_i32); lines.len()];

    for (page_idx, &(start, end)) in page_slices.iter().enumerate() {
        let mut svg = String::with_capacity(8192);
        svg.push_str(&format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {page_w} {page_h}" width="{page_w}" height="{page_h}">
<rect width="1000" height="1414" fill="#ffffff" />"##
        ));

        let table_header_y = if page_idx == 0 {
            svg.push_str(&format!(
                r##"
<rect x="0" y="0" width="1000" height="176" fill="#0f172a" />
<rect x="0" y="170" width="1000" height="6" fill="#10b981" />
<text x="48" y="64" font-family="ui-sans-serif, system-ui, sans-serif" font-size="26" font-weight="700" fill="#ffffff">{}</text>
<text x="48" y="96" font-family="ui-sans-serif, system-ui, sans-serif" font-size="14" letter-spacing="2" fill="#94a3b8">MONTHLY STATEMENT OF ACCOUNT</text>
<text x="48" y="142" font-family="ui-sans-serif, system-ui, sans-serif" font-size="15" fill="#e2e8f0">{} · Account ••••{}</text>
<text x="952" y="64" text-anchor="end" font-family="ui-sans-serif, system-ui, sans-serif" font-size="14" fill="#94a3b8">STATEMENT PERIOD</text>
<text x="952" y="92" text-anchor="end" font-family="ui-monospace, monospace" font-size="18" font-weight="600" fill="#ffffff">{} to {}</text>
<text x="952" y="142" text-anchor="end" font-family="ui-sans-serif, system-ui, sans-serif" font-size="14" fill="#34d399">Currency: {}</text>

<rect x="48" y="206" width="214" height="84" rx="10" fill="#f8fafc" stroke="#e2e8f0" />
<text x="64" y="234" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="#64748b">BEGINNING BALANCE</text>
<text x="64" y="270" font-family="ui-monospace, monospace" font-size="18" font-weight="700" fill="#0f172a">{}</text>

<rect x="278" y="206" width="214" height="84" rx="10" fill="#f0fdf4" stroke="#bbf7d0" />
<text x="294" y="234" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="#15803d">TOTAL CREDITS</text>
<text x="294" y="270" font-family="ui-monospace, monospace" font-size="18" font-weight="700" fill="#166534">{}</text>

<rect x="508" y="206" width="214" height="84" rx="10" fill="#fef2f2" stroke="#fecaca" />
<text x="524" y="234" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="#b91c1c">TOTAL DEBITS</text>
<text x="524" y="270" font-family="ui-monospace, monospace" font-size="18" font-weight="700" fill="#991b1b">{}</text>

<rect x="738" y="206" width="214" height="84" rx="10" fill="#f8fafc" stroke="#cbd5e1" />
<text x="754" y="234" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="#475569">ENDING BALANCE</text>
<text x="754" y="270" font-family="ui-monospace, monospace" font-size="18" font-weight="700" fill="#0f172a">{}</text>
"##,
                xml_escape(institution_name),
                xml_escape(account_name),
                xml_escape(account_mask),
                statement_start_date,
                statement_end_date,
                xml_escape(currency_code),
                xml_escape(&fmt_money_svg(beginning_balance, currency_code, false)),
                xml_escape(&fmt_money_svg(&total_credits, currency_code, true)),
                xml_escape(&fmt_money_svg(&(-total_debits.clone()), currency_code, true)),
                xml_escape(&fmt_money_svg(statement_ending_balance, currency_code, false)),
            ));
            330_i32
        } else {
            svg.push_str(&format!(
                r##"
<rect x="0" y="0" width="1000" height="120" fill="#0f172a" />
<rect x="0" y="114" width="1000" height="6" fill="#10b981" />
<text x="48" y="54" font-family="ui-sans-serif, system-ui, sans-serif" font-size="22" font-weight="700" fill="#ffffff">{} — Statement (Continued)</text>
<text x="48" y="88" font-family="ui-sans-serif, system-ui, sans-serif" font-size="14" fill="#cbd5e1">{} ••••{} · Period {} to {}</text>
"##,
                xml_escape(institution_name),
                xml_escape(account_name),
                xml_escape(account_mask),
                statement_start_date,
                statement_end_date,
            ));
            160_i32
        };

        svg.push_str(&format!(
            r##"
<rect x="44" y="{table_header_y}" width="912" height="44" rx="6" fill="#f1f5f9" />
<text x="60" y="{}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="700" fill="#475569">DATE</text>
<text x="176" y="{}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="700" fill="#475569">DESCRIPTION &amp; REFERENCE</text>
<text x="748" y="{}" text-anchor="end" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="700" fill="#475569">AMOUNT</text>
<text x="940" y="{}" text-anchor="end" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="700" fill="#475569">RUNNING BAL</text>
"##,
            table_header_y + 27,
            table_header_y + 27,
            table_header_y + 27,
            table_header_y + 27,
        ));

        let rows_start_y = table_header_y + 54;
        let row_step = 82_i32;
        let row_h = 72_i32;

        for (local_idx, global_idx) in (start..end).enumerate() {
            let line = &lines[global_idx];
            let run_bal = &running_balances[global_idx];
            let row_top = rows_start_y + (local_idx as i32) * row_step;
            let row_bottom = row_top + row_h;

            let ymin = ((row_top as f64 / page_h as f64) * 1000.0).round() as i32;
            let ymax = ((row_bottom as f64 / page_h as f64) * 1000.0).round() as i32;
            boxes[global_idx] = ([ymin, 44, ymax, 956], page_idx as i32);

            let bg = if local_idx % 2 == 0 { "#ffffff" } else { "#f8fafc" };
            let amt_color = if line.amount >= Decimal::from(0_i64) {
                "#15803d"
            } else {
                "#b91c1c"
            };
            let ref_label = line
                .reference
                .as_deref()
                .map(|r| format!("Ref: {r}"))
                .unwrap_or_else(|| "Electronic Entry".to_string());

            svg.push_str(&format!(
                r##"
<rect x="44" y="{row_top}" width="912" height="{row_h}" rx="6" fill="{bg}" stroke="#e2e8f0" />
<text x="60" y="{}" font-family="ui-monospace, monospace" font-size="14" fill="#334155">{}</text>
<text x="176" y="{}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="15" font-weight="600" fill="#0f172a">{}</text>
<text x="176" y="{}" font-family="ui-monospace, monospace" font-size="12" fill="#64748b">{}</text>
<text x="748" y="{}" text-anchor="end" font-family="ui-monospace, monospace" font-size="15" font-weight="700" fill="{amt_color}">{}</text>
<text x="940" y="{}" text-anchor="end" font-family="ui-monospace, monospace" font-size="14" font-weight="600" fill="#0f172a">{}</text>
"##,
                row_top + 41,
                line.transaction_date,
                row_top + 31,
                xml_escape(&line.description),
                row_top + 53,
                xml_escape(&ref_label),
                row_top + 41,
                xml_escape(&fmt_money_svg(&line.amount, currency_code, true)),
                row_top + 41,
                xml_escape(&fmt_money_svg(run_bal, currency_code, false)),
            ));
        }

        if page_idx + 1 == total_pages {
            let summary_y = rows_start_y + ((end - start) as i32) * row_step + 24;
            svg.push_str(&format!(
                r##"
<rect x="44" y="{summary_y}" width="912" height="72" rx="8" fill="#ecfdf5" stroke="#6ee7b7" />
<text x="64" y="{}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="14" font-weight="700" fill="#065f46">STATEMENT ENDING BALANCE AS OF {}</text>
<text x="64" y="{}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" fill="#047857">{} transactions · Ties to ledger account balance</text>
<text x="940" y="{}" text-anchor="end" font-family="ui-monospace, monospace" font-size="22" font-weight="700" fill="#065f46">{}</text>
"##,
                summary_y + 30,
                statement_end_date,
                summary_y + 52,
                lines.len(),
                summary_y + 44,
                xml_escape(&fmt_money_svg(statement_ending_balance, currency_code, false)),
            ));
        }

        let footer_note = if page_idx + 1 < total_pages {
            format!("Page {} of {total_pages} · Continued on next page", page_idx + 1)
        } else {
            format!("Page {} of {total_pages} · End of Statement", page_idx + 1)
        };
        svg.push_str(&format!(
            r##"
<line x1="48" y1="1336" x2="952" y2="1336" stroke="#e2e8f0" />
<text x="48" y="1366" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" fill="#94a3b8">Generated for Books Demo Reconciliation Viewer</text>
<text x="952" y="1366" text-anchor="end" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="#64748b">{footer_note}</text>
</svg>"##
        ));

        pages_svg.push(svg.into_bytes());
    }

    (pages_svg, boxes)
}

async fn ensure_period_closed(workspace_id: Uuid, closed_through: Date, actor_user_id: i64) -> laravel::Result<()> {
    let current: Option<Date> = db::query!("SELECT books_closed_through FROM workspaces WHERE id = {workspace_id}")
        .scalar()
        .await?
        .flatten();

    if let Some(prev) = current
        && prev >= closed_through
    {
        return Ok(());
    }

    PeriodCloseService::close_period(workspace_id, closed_through, actor_user_id).await?;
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

#[derive(db::FromRow)]
struct ExistingWorkspaceRow {
    id: Uuid,
    created_by: Option<i64>,
}

/// Creates the demo workspace or returns it ONLY if it already belongs to `owner_user_id`.
/// If a real user owns a workspace with the same slug, returns `Ok(None)` so demo entries
/// are never written into real books.
async fn ensure_demo_workspace(
    name: &str,
    slug: &str,
    functional_currency: &str,
    timezone: &str,
    owner_user_id: i64,
) -> laravel::Result<Option<Uuid>> {
    if let Some(existing) = db::query!("SELECT id, created_by FROM workspaces WHERE slug = {slug}")
        .select_one_as::<ExistingWorkspaceRow>()
        .await?
    {
        if existing.created_by == Some(owner_user_id) {
            return Ok(Some(existing.id));
        }
        return Ok(None);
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

    Ok(Some(ws_id))
}
