use std::collections::BTreeMap;
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::{Timestamp, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};

/// Validate that a workspace timezone string is a recognized IANA timezone.
pub fn is_valid_timezone(tz_name: &str) -> bool {
    let trimmed = tz_name.trim();
    !trimmed.is_empty() && TimeZone::get(trimmed).is_ok()
}

/// Resolve the calendar date for `now` in the workspace's IANA timezone, falling back to UTC.
pub fn date_in_timezone(now: Timestamp, tz_name: &str) -> Date {
    now.in_tz(tz_name.trim())
        .or_else(|_| now.in_tz("UTC"))
        .map(|z| z.date())
        .unwrap_or_else(|_| {
            now.to_string()[..10]
                .parse::<Date>()
                .expect("Timestamp ISO-8601 prefix is a valid civil::Date")
        })
}

/// Compute the default month-to-date `(from, to)` civil date range in the workspace's IANA timezone.
pub fn mtd_range_in_timezone(now: Timestamp, tz_name: &str) -> (Date, Date) {
    let today = date_in_timezone(now, tz_name);
    let first_of_month = Date::new(today.year(), today.month(), 1).unwrap_or(today);
    (first_of_month, today)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CashFlowSection {
    Cash,
    Operating,
    Investing,
    Financing,
}

/// Exhaustive set of canonical account subtypes used across COA presets and v1 reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalSubtype {
    Cash,
    Bank,
    BankAccounts,
    Checking,
    Savings,
    MoneyMarket,
    AccountsReceivable,
    Inventory,
    PrepaidExpense,
    TaxAsset,
    CwtAsset,
    FixedAsset,
    AccumulatedDepreciation,
    IntangibleAsset,
    Investment,
    AccountsPayable,
    CreditCard,
    CreditCards,
    TaxLiability,
    ShortTermLoan,
    LongTermDebt,
    OwnerEquity,
    OwnerDraw,
    CommonStock,
    RetainedEarnings,
    Sales,
    ServiceRevenue,
    ExemptSales,
    Cogs,
    OperatingExpense,
    Rent,
    ProfessionalFees,
    Utilities,
    Depreciation,
    InterestExpense,
    InterestIncome,
    FxGain,
    FxLoss,
}

impl CanonicalSubtype {
    pub const ALL: &'static [CanonicalSubtype] = &[
        Self::Cash,
        Self::Bank,
        Self::BankAccounts,
        Self::Checking,
        Self::Savings,
        Self::MoneyMarket,
        Self::AccountsReceivable,
        Self::Inventory,
        Self::PrepaidExpense,
        Self::TaxAsset,
        Self::CwtAsset,
        Self::FixedAsset,
        Self::AccumulatedDepreciation,
        Self::IntangibleAsset,
        Self::Investment,
        Self::AccountsPayable,
        Self::CreditCard,
        Self::CreditCards,
        Self::TaxLiability,
        Self::ShortTermLoan,
        Self::LongTermDebt,
        Self::OwnerEquity,
        Self::OwnerDraw,
        Self::CommonStock,
        Self::RetainedEarnings,
        Self::Sales,
        Self::ServiceRevenue,
        Self::ExemptSales,
        Self::Cogs,
        Self::OperatingExpense,
        Self::Rent,
        Self::ProfessionalFees,
        Self::Utilities,
        Self::Depreciation,
        Self::InterestExpense,
        Self::InterestIncome,
        Self::FxGain,
        Self::FxLoss,
    ];

    /// Exhaustive match over every canonical subtype (no wildcard fallback).
    pub fn cash_flow_section(self) -> CashFlowSection {
        match self {
            Self::Cash | Self::Bank | Self::BankAccounts | Self::Checking | Self::Savings | Self::MoneyMarket => {
                CashFlowSection::Cash
            }

            Self::AccountsReceivable
            | Self::Inventory
            | Self::PrepaidExpense
            | Self::TaxAsset
            | Self::CwtAsset
            | Self::AccumulatedDepreciation
            | Self::AccountsPayable
            | Self::CreditCard
            | Self::CreditCards
            | Self::TaxLiability
            | Self::Sales
            | Self::ServiceRevenue
            | Self::ExemptSales
            | Self::Cogs
            | Self::OperatingExpense
            | Self::Rent
            | Self::ProfessionalFees
            | Self::Utilities
            | Self::Depreciation
            | Self::InterestExpense
            | Self::InterestIncome
            | Self::FxGain
            | Self::FxLoss => CashFlowSection::Operating,

            Self::FixedAsset | Self::IntangibleAsset | Self::Investment => CashFlowSection::Investing,

            Self::ShortTermLoan
            | Self::LongTermDebt
            | Self::OwnerEquity
            | Self::OwnerDraw
            | Self::CommonStock
            | Self::RetainedEarnings => CashFlowSection::Financing,
        }
    }
}

impl FromStr for CanonicalSubtype {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cash" | "petty_cash" | "cash_and_bank" | "cash_equivalents" | "e_wallet" => Ok(Self::Cash),
            "bank" => Ok(Self::Bank),
            "bank_accounts" => Ok(Self::BankAccounts),
            "checking" => Ok(Self::Checking),
            "savings" => Ok(Self::Savings),
            "money_market" => Ok(Self::MoneyMarket),
            "accounts_receivable" => Ok(Self::AccountsReceivable),
            "inventory" => Ok(Self::Inventory),
            "prepaid_expense" => Ok(Self::PrepaidExpense),
            "tax_asset" => Ok(Self::TaxAsset),
            "cwt_asset" => Ok(Self::CwtAsset),
            "fixed_asset" | "fixed_assets" => Ok(Self::FixedAsset),
            "accumulated_depreciation" => Ok(Self::AccumulatedDepreciation),
            "intangible_asset" | "intangible_assets" => Ok(Self::IntangibleAsset),
            "investment" | "investments" => Ok(Self::Investment),
            "accounts_payable" => Ok(Self::AccountsPayable),
            "credit_card" => Ok(Self::CreditCard),
            "credit_cards" => Ok(Self::CreditCards),
            "tax_liability" => Ok(Self::TaxLiability),
            "short_term_loan" | "short_term_debt" => Ok(Self::ShortTermLoan),
            "long_term_debt" => Ok(Self::LongTermDebt),
            "owner_equity" => Ok(Self::OwnerEquity),
            "owner_draw" => Ok(Self::OwnerDraw),
            "common_stock" => Ok(Self::CommonStock),
            "retained_earnings" => Ok(Self::RetainedEarnings),
            "sales" => Ok(Self::Sales),
            "service_revenue" => Ok(Self::ServiceRevenue),
            "exempt_sales" => Ok(Self::ExemptSales),
            "cogs" => Ok(Self::Cogs),
            "operating_expense" => Ok(Self::OperatingExpense),
            "rent" => Ok(Self::Rent),
            "professional_fees" => Ok(Self::ProfessionalFees),
            "utilities" => Ok(Self::Utilities),
            "depreciation" => Ok(Self::Depreciation),
            "interest_expense" => Ok(Self::InterestExpense),
            "interest_income" => Ok(Self::InterestIncome),
            "fx_gain" => Ok(Self::FxGain),
            "fx_loss" => Ok(Self::FxLoss),
            other => Err(format!("unknown canonical subtype: {other}")),
        }
    }
}

pub fn classify_cash_flow_section(account_type: &str, subtype: Option<&str>) -> CashFlowSection {
    if let Some(raw) = subtype
        && let Ok(parsed) = raw.parse::<CanonicalSubtype>()
    {
        return parsed.cash_flow_section();
    }
    match account_type {
        "equity" => CashFlowSection::Financing,
        _ => CashFlowSection::Operating,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TrialBalanceRow {
    pub account_id: Uuid,
    pub account_number: String,
    pub account_name: String,
    pub account_type: String,
    pub normal_balance: String,
    pub total_debit: Decimal,
    pub total_credit: Decimal,
    pub net_debit: Decimal,
    pub net_credit: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrialBalanceReport {
    pub from: Option<Date>,
    pub to: Date,
    pub rows: Vec<TrialBalanceRow>,
    pub total_debits: Decimal,
    pub total_credits: Decimal,
    pub is_balanced: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountAmountRow {
    pub account_id: Uuid,
    pub account_number: String,
    pub account_name: String,
    pub account_type: String,
    pub subtype: Option<String>,
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfitAndLossReport {
    pub from: Date,
    pub to: Date,
    pub revenue: Vec<AccountAmountRow>,
    pub cost_of_revenue: Vec<AccountAmountRow>,
    pub expenses: Vec<AccountAmountRow>,
    pub other_income: Vec<AccountAmountRow>,
    pub other_expenses: Vec<AccountAmountRow>,
    pub total_revenue: Decimal,
    pub total_cost_of_revenue: Decimal,
    pub gross_profit: Decimal,
    pub total_expenses: Decimal,
    pub operating_income: Decimal,
    pub total_other_income: Decimal,
    pub total_other_expenses: Decimal,
    pub net_other_income: Decimal,
    pub net_income: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct BalanceSheetReport {
    pub as_of: Date,
    pub point_in_time_note: String,
    pub assets: Vec<AccountAmountRow>,
    pub liabilities: Vec<AccountAmountRow>,
    pub equity: Vec<AccountAmountRow>,
    pub current_earnings: Decimal,
    pub total_assets: Decimal,
    pub total_liabilities: Decimal,
    pub total_equity: Decimal,
    pub liabilities_and_equity: Decimal,
    pub out_of_balance_amount: Decimal,
    pub is_balanced: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeneralLedgerLine {
    pub journal_id: Uuid,
    pub entry_number: String,
    pub entry_date: Date,
    pub description: String,
    pub line_description: Option<String>,
    pub reference: Option<String>,
    pub debit: Decimal,
    pub credit: Decimal,
    pub running_balance: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeneralLedgerAccountSection {
    pub account_id: Uuid,
    pub account_number: String,
    pub account_name: String,
    pub account_type: String,
    pub normal_balance: String,
    pub opening_balance: Decimal,
    pub closing_balance: Decimal,
    pub lines: Vec<GeneralLedgerLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeneralLedgerReport {
    pub from: Date,
    pub to: Date,
    pub accounts: Vec<GeneralLedgerAccountSection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CashFlowItem {
    pub account_id: Option<Uuid>,
    pub label: String,
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct CashFlowReport {
    pub from: Date,
    pub to: Date,
    pub beginning_cash: Decimal,
    pub net_income: Decimal,
    pub operating_items: Vec<CashFlowItem>,
    pub investing_items: Vec<CashFlowItem>,
    pub financing_items: Vec<CashFlowItem>,
    pub operating_cash_flow: Decimal,
    pub investing_cash_flow: Decimal,
    pub financing_cash_flow: Decimal,
    pub net_change_in_cash: Decimal,
    pub ending_cash: Decimal,
    pub actual_ending_cash: Decimal,
    pub is_reconciled: bool,
}

/// `buwiz-forms::UniversalTaxPayload`-aligned income source item.
#[derive(Debug, Clone, Serialize)]
pub struct TaxIncomeSource {
    pub bir_income_category: String,
    pub vat_classification: String,
    pub is_vat_exempt: bool,
    pub atc_code: Option<String>,
    pub gross_amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaxCodeAggregate {
    pub tax_code_id: Uuid,
    pub code: String,
    pub name: String,
    pub tax_type: String,
    pub atc_code: Option<String>,
    pub rate: Decimal,
    pub party_tin: Option<String>,
    pub net_tax_amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaxControlDelta {
    pub source_key: String,
    pub account_id: Uuid,
    pub account_number: String,
    pub account_name: String,
    pub period_delta: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaxSummaryReport {
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub tin: Option<String>,
    pub currency_code: String,
    pub period_start: Date,
    pub period_end: Date,
    pub income_sources: Vec<TaxIncomeSource>,
    pub tax_code_aggregates: Vec<TaxCodeAggregate>,
    pub creditable_withholdings: Decimal,
    pub ewt_payable_total: Decimal,
    pub output_vat_total: Decimal,
    pub input_vat_total: Decimal,
    pub net_vat_payable: Decimal,
    pub control_account_deltas: Vec<TaxControlDelta>,
}

#[derive(db::FromRow)]
struct AccountAggRow {
    account_id: Uuid,
    account_number: String,
    account_name: String,
    account_type: String,
    subtype: Option<String>,
    normal_balance: String,
    total_debit: Decimal,
    total_credit: Decimal,
}

fn account_signed_balance(normal_balance: &str, debit: Decimal, credit: Decimal) -> Decimal {
    if normal_balance == "credit" {
        credit - debit
    } else {
        debit - credit
    }
}

pub struct ReportService;

impl ReportService {
    /// Trial Balance over posted journals only (optionally bounded by `from`, always `<= to`).
    pub async fn trial_balance(
        workspace_id: Uuid,
        from: Option<Date>,
        to: Date,
    ) -> laravel::Result<TrialBalanceReport> {
        let raw_rows: Vec<AccountAggRow> = if let Some(from_date) = from {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.subtype,
                        a.normal_balance,
                        COALESCE(SUM(jl.debit), 0) AS total_debit,
                        COALESCE(SUM(jl.credit), 0) AS total_credit
                 FROM accounts a
                 INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 WHERE a.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date >= {from_date}
                   AND jh.entry_date <= {to}
                 GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance
                 ORDER BY a.account_number ASC"
            )
            .select_as()
            .await?
        } else {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.subtype,
                        a.normal_balance,
                        COALESCE(SUM(jl.debit), 0) AS total_debit,
                        COALESCE(SUM(jl.credit), 0) AS total_credit
                 FROM accounts a
                 INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 WHERE a.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date <= {to}
                 GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance
                 ORDER BY a.account_number ASC"
            )
            .select_as()
            .await?
        };

        let mut rows = Vec::with_capacity(raw_rows.len());
        let mut total_debits = Decimal::from(0);
        let mut total_credits = Decimal::from(0);

        for r in raw_rows {
            let diff = r.total_debit.clone() - r.total_credit.clone();
            let (net_debit, net_credit) = if diff >= Decimal::from(0) {
                (diff, Decimal::from(0))
            } else {
                (Decimal::from(0), -diff)
            };
            total_debits += r.total_debit.clone();
            total_credits += r.total_credit.clone();
            rows.push(TrialBalanceRow {
                account_id: r.account_id,
                account_number: r.account_number,
                account_name: r.account_name,
                account_type: r.account_type,
                normal_balance: r.normal_balance,
                total_debit: r.total_debit,
                total_credit: r.total_credit,
                net_debit,
                net_credit,
            });
        }

        let is_balanced = total_debits == total_credits;
        Ok(TrialBalanceReport {
            from,
            to,
            rows,
            total_debits,
            total_credits,
            is_balanced,
        })
    }

    pub fn trial_balance_csv(report: &TrialBalanceReport) -> String {
        let mut out =
            String::from("account_number,account_name,account_type,total_debit,total_credit,net_debit,net_credit\n");
        for r in &report.rows {
            out.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                csv_escape(&r.account_number),
                csv_escape(&r.account_name),
                csv_escape(&r.account_type),
                r.total_debit,
                r.total_credit,
                r.net_debit,
                r.net_credit
            ));
        }
        out
    }

    /// Profit & Loss (Income Statement) over posted journals in `[from, to]`.
    pub async fn profit_and_loss(workspace_id: Uuid, from: Date, to: Date) -> laravel::Result<ProfitAndLossReport> {
        if to < from {
            return Err(laravel::Error::msg("Report end date must be on or after start date"));
        }

        let raw_rows: Vec<AccountAggRow> = db::query!(
            "SELECT a.id AS account_id,
                    a.account_number,
                    a.name AS account_name,
                    a.account_type,
                    a.subtype,
                    a.normal_balance,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM accounts a
             INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE a.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
               AND a.account_type IN ('revenue', 'cost_of_revenue', 'expense', 'other_income', 'other_expense')
             GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance
             ORDER BY a.account_number ASC"
        )
        .select_as()
        .await?;

        let mut revenue = Vec::new();
        let mut cost_of_revenue = Vec::new();
        let mut expenses = Vec::new();
        let mut other_income = Vec::new();
        let mut other_expenses = Vec::new();

        let mut total_revenue = Decimal::from(0);
        let mut total_cost_of_revenue = Decimal::from(0);
        let mut total_expenses = Decimal::from(0);
        let mut total_other_income = Decimal::from(0);
        let mut total_other_expenses = Decimal::from(0);

        for r in raw_rows {
            let amount = account_signed_balance(&r.normal_balance, r.total_debit, r.total_credit);
            let item = AccountAmountRow {
                account_id: r.account_id,
                account_number: r.account_number,
                account_name: r.account_name,
                account_type: r.account_type.clone(),
                subtype: r.subtype,
                amount: amount.clone(),
            };
            match r.account_type.as_str() {
                "revenue" => {
                    total_revenue += amount;
                    revenue.push(item);
                }
                "cost_of_revenue" => {
                    total_cost_of_revenue += amount;
                    cost_of_revenue.push(item);
                }
                "expense" => {
                    total_expenses += amount;
                    expenses.push(item);
                }
                "other_income" => {
                    total_other_income += amount;
                    other_income.push(item);
                }
                "other_expense" => {
                    total_other_expenses += amount;
                    other_expenses.push(item);
                }
                _ => {}
            }
        }

        let gross_profit = total_revenue.clone() - total_cost_of_revenue.clone();
        let operating_income = gross_profit.clone() - total_expenses.clone();
        let net_other_income = total_other_income.clone() - total_other_expenses.clone();
        let net_income = operating_income.clone() + net_other_income.clone();

        Ok(ProfitAndLossReport {
            from,
            to,
            revenue,
            cost_of_revenue,
            expenses,
            other_income,
            other_expenses,
            total_revenue,
            total_cost_of_revenue,
            gross_profit,
            total_expenses,
            operating_income,
            total_other_income,
            total_other_expenses,
            net_other_income,
            net_income,
        })
    }

    /// Point-in-time Balance Sheet as of `as_of`.
    /// Journals voided strictly AFTER `as_of` (in workspace timezone) are still included
    /// as of `as_of` for point-in-time subledger consistency.
    pub async fn balance_sheet(workspace_id: Uuid, as_of: Date) -> laravel::Result<BalanceSheetReport> {
        let raw_rows: Vec<AccountAggRow> = db::query!(
            "SELECT a.id AS account_id,
                    a.account_number,
                    a.name AS account_name,
                    a.account_type,
                    a.subtype,
                    a.normal_balance,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM accounts a
             INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             INNER JOIN workspaces w ON w.id = jh.workspace_id
             WHERE a.workspace_id = {workspace_id}
               AND jh.entry_date <= {as_of}
               AND (
                   jh.status = 'posted'
                   OR (
                       jh.status = 'void'
                       AND jh.voided_at IS NOT NULL
                       AND (jh.voided_at AT TIME ZONE w.timezone)::date > {as_of}
                   )
               )
             GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance
             ORDER BY a.account_number ASC"
        )
        .select_as()
        .await?;

        let mut assets = Vec::new();
        let mut liabilities = Vec::new();
        let mut equity = Vec::new();

        let mut total_assets = Decimal::from(0);
        let mut total_liabilities = Decimal::from(0);
        let mut equity_accounts_total = Decimal::from(0);
        let mut current_earnings = Decimal::from(0);

        for r in raw_rows {
            match r.account_type.as_str() {
                "asset" => {
                    let amount = r.total_debit - r.total_credit;
                    total_assets += amount.clone();
                    assets.push(AccountAmountRow {
                        account_id: r.account_id,
                        account_number: r.account_number,
                        account_name: r.account_name,
                        account_type: r.account_type,
                        subtype: r.subtype,
                        amount,
                    });
                }
                "liability" => {
                    let amount = r.total_credit - r.total_debit;
                    total_liabilities += amount.clone();
                    liabilities.push(AccountAmountRow {
                        account_id: r.account_id,
                        account_number: r.account_number,
                        account_name: r.account_name,
                        account_type: r.account_type,
                        subtype: r.subtype,
                        amount,
                    });
                }
                "equity" => {
                    let amount = r.total_credit - r.total_debit;
                    equity_accounts_total += amount.clone();
                    equity.push(AccountAmountRow {
                        account_id: r.account_id,
                        account_number: r.account_number,
                        account_name: r.account_name,
                        account_type: r.account_type,
                        subtype: r.subtype,
                        amount,
                    });
                }
                "revenue" | "cost_of_revenue" | "expense" | "other_income" | "other_expense" => {
                    current_earnings += r.total_credit - r.total_debit;
                }
                _ => {}
            }
        }

        let total_equity = equity_accounts_total + current_earnings.clone();
        let liabilities_and_equity = total_liabilities.clone() + total_equity.clone();
        let out_of_balance_amount = total_assets.clone() - liabilities_and_equity.clone();
        let is_balanced = out_of_balance_amount == Decimal::from(0);

        Ok(BalanceSheetReport {
            as_of,
            point_in_time_note:
                "Point-in-time Balance Sheet: includes posted journals on or before as_of and journals voided strictly after as_of."
                    .into(),
            assets,
            liabilities,
            equity,
            current_earnings,
            total_assets,
            total_liabilities,
            total_equity,
            liabilities_and_equity,
            out_of_balance_amount,
            is_balanced,
        })
    }

    /// General Ledger with exact opening balance before `from` and running balance per account.
    pub async fn general_ledger(
        workspace_id: Uuid,
        account_id: Option<Uuid>,
        from: Date,
        to: Date,
    ) -> laravel::Result<GeneralLedgerReport> {
        if to < from {
            return Err(laravel::Error::msg("Report end date must be on or after start date"));
        }

        #[derive(db::FromRow)]
        struct OpeningRow {
            account_id: Uuid,
            account_number: String,
            account_name: String,
            account_type: String,
            normal_balance: String,
            opening_debit: Decimal,
            opening_credit: Decimal,
        }

        #[derive(db::FromRow)]
        struct GlLineRow {
            account_id: Uuid,
            account_number: String,
            account_name: String,
            account_type: String,
            normal_balance: String,
            journal_id: Uuid,
            entry_number: String,
            entry_date: Date,
            description: String,
            line_description: Option<String>,
            reference: Option<String>,
            debit: Decimal,
            credit: Decimal,
        }

        let opening_rows: Vec<OpeningRow> = if let Some(acct_id) = account_id {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.normal_balance,
                        COALESCE(SUM(jl.debit), 0) AS opening_debit,
                        COALESCE(SUM(jl.credit), 0) AS opening_credit
                 FROM accounts a
                 LEFT JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
                 LEFT JOIN journal_headers jh ON jh.id = jl.journal_header_id
                      AND jh.status = 'posted'
                      AND jh.entry_date < {from}
                 WHERE a.workspace_id = {workspace_id}
                   AND a.id = {acct_id}
                   AND (jl.id IS NULL OR jh.id IS NOT NULL)
                 GROUP BY a.id, a.account_number, a.name, a.account_type, a.normal_balance
                 ORDER BY a.account_number ASC"
            )
            .select_as()
            .await?
        } else {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.normal_balance,
                        COALESCE(SUM(jl.debit), 0) AS opening_debit,
                        COALESCE(SUM(jl.credit), 0) AS opening_credit
                 FROM accounts a
                 INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 WHERE a.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date < {from}
                 GROUP BY a.id, a.account_number, a.name, a.account_type, a.normal_balance
                 ORDER BY a.account_number ASC"
            )
            .select_as()
            .await?
        };

        let period_lines: Vec<GlLineRow> = if let Some(acct_id) = account_id {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.normal_balance,
                        jh.id AS journal_id,
                        jh.entry_number,
                        jh.entry_date,
                        jh.description,
                        jl.description AS line_description,
                        jh.reference,
                        jl.debit,
                        jl.credit
                 FROM journal_lines jl
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 INNER JOIN accounts a ON a.id = jl.account_id
                 WHERE jl.workspace_id = {workspace_id}
                   AND jl.account_id = {acct_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date >= {from}
                   AND jh.entry_date <= {to}
                 ORDER BY a.account_number ASC, jh.entry_date ASC, jh.entry_number ASC, jl.line_number ASC"
            )
            .select_as()
            .await?
        } else {
            db::query!(
                "SELECT a.id AS account_id,
                        a.account_number,
                        a.name AS account_name,
                        a.account_type,
                        a.normal_balance,
                        jh.id AS journal_id,
                        jh.entry_number,
                        jh.entry_date,
                        jh.description,
                        jl.description AS line_description,
                        jh.reference,
                        jl.debit,
                        jl.credit
                 FROM journal_lines jl
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 INNER JOIN accounts a ON a.id = jl.account_id
                 WHERE jl.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date >= {from}
                   AND jh.entry_date <= {to}
                 ORDER BY a.account_number ASC, jh.entry_date ASC, jh.entry_number ASC, jl.line_number ASC"
            )
            .select_as()
            .await?
        };

        let mut sections: BTreeMap<(String, Uuid), GeneralLedgerAccountSection> = BTreeMap::new();
        for o in opening_rows {
            let opening = account_signed_balance(&o.normal_balance, o.opening_debit, o.opening_credit);
            sections.insert(
                (o.account_number.clone(), o.account_id),
                GeneralLedgerAccountSection {
                    account_id: o.account_id,
                    account_number: o.account_number,
                    account_name: o.account_name,
                    account_type: o.account_type,
                    normal_balance: o.normal_balance,
                    opening_balance: opening.clone(),
                    closing_balance: opening,
                    lines: Vec::new(),
                },
            );
        }

        for row in period_lines {
            let key = (row.account_number.clone(), row.account_id);
            let section = sections.entry(key).or_insert_with(|| GeneralLedgerAccountSection {
                account_id: row.account_id,
                account_number: row.account_number,
                account_name: row.account_name,
                account_type: row.account_type,
                normal_balance: row.normal_balance,
                opening_balance: Decimal::from(0),
                closing_balance: Decimal::from(0),
                lines: Vec::new(),
            });
            let delta = account_signed_balance(&section.normal_balance, row.debit.clone(), row.credit.clone());
            section.closing_balance += delta;
            section.lines.push(GeneralLedgerLine {
                journal_id: row.journal_id,
                entry_number: row.entry_number,
                entry_date: row.entry_date,
                description: row.description,
                line_description: row.line_description,
                reference: row.reference,
                debit: row.debit,
                credit: row.credit,
                running_balance: section.closing_balance.clone(),
            });
        }

        Ok(GeneralLedgerReport {
            from,
            to,
            accounts: sections.into_values().collect(),
        })
    }

    pub fn general_ledger_csv(report: &GeneralLedgerReport) -> String {
        let mut out = String::from(
            "account_number,account_name,entry_date,entry_number,description,reference,debit,credit,running_balance\n",
        );
        for acct in &report.accounts {
            for line in &acct.lines {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{},{}\n",
                    csv_escape(&acct.account_number),
                    csv_escape(&acct.account_name),
                    line.entry_date,
                    csv_escape(&line.entry_number),
                    csv_escape(&line.description),
                    csv_escape(line.reference.as_deref().unwrap_or("")),
                    line.debit,
                    line.credit,
                    line.running_balance
                ));
            }
        }
        out
    }

    /// Indirect-method Cash Flow Statement over posted journals in `[from, to]`.
    /// Derives `beginning_cash` from actual posted cash/bank balances prior to `from` (never 0)
    /// and exhaustively classifies every canonical subtype.
    pub async fn cash_flow(workspace_id: Uuid, from: Date, to: Date) -> laravel::Result<CashFlowReport> {
        if to < from {
            return Err(laravel::Error::msg("Report end date must be on or after start date"));
        }

        let prior_rows: Vec<AccountAggRow> = db::query!(
            "SELECT a.id AS account_id,
                    a.account_number,
                    a.name AS account_name,
                    a.account_type,
                    a.subtype,
                    a.normal_balance,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM accounts a
             INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE a.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date < {from}
             GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance"
        )
        .select_as()
        .await?;

        let mut beginning_cash = Decimal::from(0);
        for r in prior_rows {
            if classify_cash_flow_section(&r.account_type, r.subtype.as_deref()) == CashFlowSection::Cash {
                beginning_cash += r.total_debit - r.total_credit;
            }
        }

        let period_rows: Vec<AccountAggRow> = db::query!(
            "SELECT a.id AS account_id,
                    a.account_number,
                    a.name AS account_name,
                    a.account_type,
                    a.subtype,
                    a.normal_balance,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM accounts a
             INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE a.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
             GROUP BY a.id, a.account_number, a.name, a.account_type, a.subtype, a.normal_balance
             ORDER BY a.account_number ASC"
        )
        .select_as()
        .await?;

        let mut net_income = Decimal::from(0);
        let mut period_cash_delta = Decimal::from(0);
        let mut operating_items = Vec::new();
        let mut investing_items = Vec::new();
        let mut financing_items = Vec::new();
        let mut operating_adjustments = Decimal::from(0);
        let mut investing_cash_flow = Decimal::from(0);
        let mut financing_cash_flow = Decimal::from(0);

        for r in period_rows {
            let is_pnl = matches!(
                r.account_type.as_str(),
                "revenue" | "cost_of_revenue" | "expense" | "other_income" | "other_expense"
            );
            if is_pnl {
                net_income += r.total_credit - r.total_debit;
                continue;
            }

            let section = classify_cash_flow_section(&r.account_type, r.subtype.as_deref());
            match section {
                CashFlowSection::Cash => {
                    period_cash_delta += r.total_debit - r.total_credit;
                }
                CashFlowSection::Operating => {
                    let cash_effect = r.total_credit - r.total_debit;
                    if cash_effect != Decimal::from(0) {
                        operating_adjustments += cash_effect.clone();
                        operating_items.push(CashFlowItem {
                            account_id: Some(r.account_id),
                            label: format!("Change in {}", r.account_name),
                            amount: cash_effect,
                        });
                    }
                }
                CashFlowSection::Investing => {
                    let cash_effect = r.total_credit - r.total_debit;
                    if cash_effect != Decimal::from(0) {
                        investing_cash_flow += cash_effect.clone();
                        investing_items.push(CashFlowItem {
                            account_id: Some(r.account_id),
                            label: r.account_name,
                            amount: cash_effect,
                        });
                    }
                }
                CashFlowSection::Financing => {
                    let cash_effect = r.total_credit - r.total_debit;
                    if cash_effect != Decimal::from(0) {
                        financing_cash_flow += cash_effect.clone();
                        financing_items.push(CashFlowItem {
                            account_id: Some(r.account_id),
                            label: r.account_name,
                            amount: cash_effect,
                        });
                    }
                }
            }
        }

        let operating_cash_flow = net_income.clone() + operating_adjustments;
        let net_change_in_cash =
            operating_cash_flow.clone() + investing_cash_flow.clone() + financing_cash_flow.clone();
        let ending_cash = beginning_cash.clone() + net_change_in_cash.clone();
        let actual_ending_cash = beginning_cash.clone() + period_cash_delta;
        let is_reconciled = ending_cash == actual_ending_cash;

        Ok(CashFlowReport {
            from,
            to,
            beginning_cash,
            net_income,
            operating_items,
            investing_items,
            financing_items,
            operating_cash_flow,
            investing_cash_flow,
            financing_cash_flow,
            net_change_in_cash,
            ending_cash,
            actual_ending_cash,
            is_reconciled,
        })
    }
}

pub struct TaxExportService;

impl TaxExportService {
    /// Produces a deterministic `buwiz-forms::UniversalTaxPayload`-aligned tax summary
    /// over posted journals in `[from, to]`.
    pub async fn tax_summary(workspace_id: Uuid, from: Date, to: Date) -> laravel::Result<TaxSummaryReport> {
        if to < from {
            return Err(laravel::Error::msg("Report end date must be on or after start date"));
        }

        #[derive(db::FromRow)]
        struct WorkspaceTaxMeta {
            name: String,
            tax_id: Option<String>,
            functional_currency: String,
        }

        let ws: WorkspaceTaxMeta = db::query!(
            "SELECT name, tax_id, functional_currency
             FROM workspaces
             WHERE id = {workspace_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Workspace not found"))?;

        #[derive(db::FromRow)]
        struct IncomeSourceRow {
            bir_income_category: Option<String>,
            vat_classification: Option<String>,
            is_vat_exempt: bool,
            default_atc_code: Option<String>,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let income_rows: Vec<IncomeSourceRow> = db::query!(
            "SELECT a.bir_income_category,
                    a.vat_classification,
                    a.is_vat_exempt,
                    a.default_atc_code,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM journal_lines jl
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             INNER JOIN accounts a ON a.id = jl.account_id
             WHERE jl.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
               AND a.account_type IN ('revenue', 'other_income')
             GROUP BY a.bir_income_category, a.vat_classification, a.is_vat_exempt, a.default_atc_code
             ORDER BY a.bir_income_category NULLS LAST, a.vat_classification NULLS LAST"
        )
        .select_as()
        .await?;

        let income_sources: Vec<TaxIncomeSource> = income_rows
            .into_iter()
            .filter_map(|r| {
                let gross = r.total_credit - r.total_debit;
                if gross == Decimal::from(0) {
                    return None;
                }
                Some(TaxIncomeSource {
                    bir_income_category: r.bir_income_category.unwrap_or_else(|| "BusinessVat".into()),
                    vat_classification: r.vat_classification.unwrap_or_else(|| "vatable".into()),
                    is_vat_exempt: r.is_vat_exempt,
                    atc_code: r.default_atc_code,
                    gross_amount: gross,
                })
            })
            .collect();

        #[derive(db::FromRow)]
        struct TaxLineAggRow {
            tax_code_id: Uuid,
            code: String,
            name: String,
            tax_type: String,
            account_type: String,
            atc_code: Option<String>,
            rate: Decimal,
            party_tin: Option<String>,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let tax_rows: Vec<TaxLineAggRow> = db::query!(
            "SELECT tc.id AS tax_code_id,
                    tc.code,
                    tc.name,
                    tc.tax_type,
                    a.account_type,
                    tc.atc_code,
                    tc.rate,
                    p.tax_id AS party_tin,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM journal_lines jl
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             INNER JOIN accounts a ON a.id = jl.account_id
             INNER JOIN tax_codes tc ON tc.id = jl.tax_code_id
             LEFT JOIN parties p ON p.id = COALESCE(jl.party_id, jh.party_id)
             WHERE jl.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
             GROUP BY tc.id, tc.code, tc.name, tc.tax_type, a.account_type, tc.atc_code, tc.rate, p.tax_id
             ORDER BY tc.tax_type ASC, tc.code ASC, p.tax_id NULLS LAST"
        )
        .select_as()
        .await?;

        let mut creditable_withholdings = Decimal::from(0);
        let mut ewt_payable_total = Decimal::from(0);
        let mut output_vat_total = Decimal::from(0);
        let mut input_vat_total = Decimal::from(0);
        let mut tax_code_aggregates = Vec::with_capacity(tax_rows.len());

        for r in tax_rows {
            if r.tax_type == "vat" && r.account_type != "asset" && r.account_type != "liability" {
                // Only balance-sheet VAT tax accounts (asset = Input VAT, liability = Output VAT)
                // represent actual VAT amounts; revenue/expense lines tagged with a VAT code carry
                // the taxable base, not tax.
                continue;
            }
            let is_input_vat = r.tax_type == "vat" && r.account_type == "asset";
            let is_output_vat = r.tax_type == "vat" && r.account_type == "liability";
            let net_tax = if is_input_vat || r.tax_type == "cwt" {
                r.total_debit - r.total_credit
            } else {
                r.total_credit - r.total_debit
            };
            if is_input_vat {
                input_vat_total += net_tax.clone();
            } else if is_output_vat {
                output_vat_total += net_tax.clone();
            } else if r.tax_type == "cwt" {
                creditable_withholdings += net_tax.clone();
            } else if r.tax_type == "ewt" {
                ewt_payable_total += net_tax.clone();
            }
            tax_code_aggregates.push(TaxCodeAggregate {
                tax_code_id: r.tax_code_id,
                code: r.code,
                name: r.name,
                tax_type: r.tax_type,
                atc_code: r.atc_code,
                rate: r.rate,
                party_tin: r.party_tin,
                net_tax_amount: net_tax,
            });
        }

        #[derive(db::FromRow)]
        struct ControlDeltaRow {
            source_key: String,
            account_id: Uuid,
            account_number: String,
            account_name: String,
            normal_balance: String,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let control_rows: Vec<ControlDeltaRow> = db::query!(
            "SELECT cm.source_key,
                    a.id AS account_id,
                    a.account_number,
                    a.name AS account_name,
                    a.normal_balance,
                    COALESCE(SUM(CASE WHEN jh.id IS NOT NULL THEN jl.debit ELSE 0 END), 0) AS total_debit,
                    COALESCE(SUM(CASE WHEN jh.id IS NOT NULL THEN jl.credit ELSE 0 END), 0) AS total_credit
             FROM category_mappings cm
             INNER JOIN accounts a ON a.id = cm.account_id
             LEFT JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             LEFT JOIN journal_headers jh ON jh.id = jl.journal_header_id
                  AND jh.status = 'posted'
                  AND jh.entry_date >= {from}
                  AND jh.entry_date <= {to}
             WHERE cm.workspace_id = {workspace_id}
               AND cm.mapping_type = 'tax'
             GROUP BY cm.source_key, a.id, a.account_number, a.name, a.normal_balance
             ORDER BY cm.source_key ASC"
        )
        .select_as()
        .await?;

        let control_account_deltas = control_rows
            .into_iter()
            .map(|r| TaxControlDelta {
                source_key: r.source_key,
                account_id: r.account_id,
                account_number: r.account_number,
                account_name: r.account_name,
                period_delta: account_signed_balance(&r.normal_balance, r.total_debit, r.total_credit),
            })
            .collect();

        let net_vat_payable = output_vat_total.clone() - input_vat_total.clone();
        Ok(TaxSummaryReport {
            workspace_id,
            workspace_name: ws.name,
            tin: ws.tax_id,
            currency_code: ws.functional_currency,
            period_start: from,
            period_end: to,
            income_sources,
            tax_code_aggregates,
            creditable_withholdings,
            ewt_payable_total,
            output_vat_total,
            input_vat_total,
            net_vat_payable,
            control_account_deltas,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardRecentTransaction {
    pub id: Uuid,
    pub entry_number: String,
    pub entry_date: Date,
    pub description: String,
    #[serde(rename = "type")]
    pub transaction_type: String,
    pub status: String,
    pub amount: Decimal,
    pub foreign_amount: Decimal,
    pub currency_code: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardSummaryData {
    pub cash_on_hand: Decimal,
    pub mtd_net_income: Decimal,
    pub mtd_revenue: Decimal,
    pub mtd_expenses: Decimal,
    pub draft_journal_count: i64,
    pub in_progress_reconciliations: i64,
    pub recent_transactions: Vec<DashboardRecentTransaction>,
}

impl ReportService {
    /// Workspace Overview dashboard summary (posted-only KPIs + draft/reconciliation counts + recent journals).
    pub async fn dashboard_summary(workspace_id: Uuid, as_of: Date) -> laravel::Result<DashboardSummaryData> {
        let month_start = Date::new(as_of.year(), as_of.month(), 1)
            .map_err(|e| laravel::Error::msg(format!("Invalid month start date: {e}")))?;

        // Posted cash balance across cash/bank/e-wallet/petty-cash accounts up to as_of
        #[derive(db::FromRow)]
        struct CashRow {
            total_debit: Decimal,
            total_credit: Decimal,
        }
        let cash_rows: Vec<CashRow> = db::query!(
            "SELECT COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM accounts a
             INNER JOIN journal_lines jl ON jl.account_id = a.id AND jl.workspace_id = {workspace_id}
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE a.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.entry_date <= {as_of}
               AND a.subtype IN ('cash', 'bank', 'e_wallet', 'cash_and_bank', 'petty_cash', 'cash_equivalents')"
        )
        .select_as()
        .await?;
        let cash_on_hand = cash_rows
            .into_iter()
            .fold(Decimal::from(0), |acc, r| acc + (r.total_debit - r.total_credit));

        // MTD Profit & Loss (posted-only)
        let pnl = Self::profit_and_loss(workspace_id, month_start, as_of).await?;
        let mtd_revenue = pnl.total_revenue + pnl.total_other_income;
        let mtd_expenses = pnl.total_cost_of_revenue + pnl.total_expenses + pnl.total_other_expenses;
        let mtd_net_income = pnl.net_income;

        let draft_journal_count: i64 =
            db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {workspace_id} AND status = 'draft'")
                .scalar()
                .await?
                .unwrap_or(0);

        let in_progress_reconciliations: i64 = db::query!(
            "SELECT COUNT(*) FROM reconciliations WHERE workspace_id = {workspace_id} AND status = 'in_progress'"
        )
        .scalar()
        .await?
        .unwrap_or(0);

        #[derive(db::FromRow)]
        struct RecentTxRow {
            id: Uuid,
            entry_number: String,
            entry_date: Date,
            description: String,
            transaction_type: String,
            status: String,
            amount: Decimal,
            foreign_amount: Decimal,
            currency_code: String,
        }
        let recent_rows: Vec<RecentTxRow> = db::query!(
            "SELECT jh.id,
                    jh.entry_number,
                    jh.entry_date,
                    jh.description,
                    jh.transaction_type,
                    jh.status,
                    COALESCE(SUM(jl.debit), 0) AS amount,
                    COALESCE(SUM(jl.foreign_debit), 0) AS foreign_amount,
                    jh.currency_code
             FROM journal_headers jh
             LEFT JOIN journal_lines jl ON jl.journal_header_id = jh.id AND jl.workspace_id = {workspace_id}
             WHERE jh.workspace_id = {workspace_id}
             GROUP BY jh.id, jh.entry_number, jh.entry_date, jh.description, jh.transaction_type, jh.status, jh.currency_code, jh.created_at
             ORDER BY jh.entry_date DESC, jh.created_at DESC
             LIMIT 10"
        )
        .select_as()
        .await?;

        let recent_transactions = recent_rows
            .into_iter()
            .map(|r| DashboardRecentTransaction {
                id: r.id,
                entry_number: r.entry_number,
                entry_date: r.entry_date,
                description: r.description,
                transaction_type: r.transaction_type,
                status: r.status,
                amount: r.amount,
                foreign_amount: r.foreign_amount,
                currency_code: r.currency_code,
            })
            .collect();

        Ok(DashboardSummaryData {
            cash_on_hand,
            mtd_net_income,
            mtd_revenue,
            mtd_expenses,
            draft_journal_count,
            in_progress_reconciliations,
            recent_transactions,
        })
    }
}

fn csv_escape(value: &str) -> String {
    let trimmed_start = value.trim_start_matches([' ', '\t']);
    let starts_with_formula = value.starts_with(['=', '+', '@', '\t', '\r'])
        || trimmed_start.starts_with(['=', '+', '@'])
        || ((value.starts_with('-') || trimmed_start.starts_with('-')) && value.trim().parse::<Decimal>().is_err());

    let safe = if starts_with_formula {
        format!("'{value}")
    } else {
        value.to_string()
    };

    if safe.contains(',') || safe.contains('"') || safe.contains('\n') || safe.contains('\r') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}
