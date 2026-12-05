use laravel::model::model;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::{Timestamp, civil::Date};

#[model]
pub struct Account {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub account_number: String,
    pub name: String,
    pub account_type: String,
    pub subtype: Option<String>,
    pub normal_balance: String,
    pub currency_code: String,
    pub description: Option<String>,
    pub is_system: bool,
    pub is_active: bool,
    pub bir_income_category: Option<String>,
    pub vat_classification: Option<String>,
    pub is_vat_exempt: bool,
    pub default_atc_code: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct TaxCode {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub code: String,
    pub name: String,
    pub tax_type: String,
    pub atc_code: Option<String>,
    pub rate: Decimal,
    pub vat_classification: Option<String>,
    pub account_id: Option<Uuid>,
    pub effective_from: Date,
    pub effective_to: Option<Date>,
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct CategoryMapping {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub mapping_type: String,
    pub source_key: String,
    pub account_id: Uuid,
    pub tax_code_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct ExchangeRate {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub from_currency: String,
    pub to_currency: String,
    pub rate: Decimal,
    pub effective_date: Date,
    pub source: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Party {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub party_type: String,
    pub tax_id: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub address: Option<String>,
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Dimension {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub dimension_type: String,
    pub code: String,
    pub name: String,
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct FinancialAccount {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub account_id: Uuid,
    pub name: String,
    pub institution_name: Option<String>,
    pub account_mask: Option<String>,
    pub account_kind: String,
    pub currency_code: String,
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct JournalHeader {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub entry_number: String,
    pub entry_date: Date,
    pub transaction_type: String,
    pub status: String,
    pub description: String,
    pub reference: Option<String>,
    pub currency_code: String,
    pub party_id: Option<Uuid>,
    pub reverses_journal_id: Option<Uuid>,
    pub reversed_by_journal_id: Option<Uuid>,
    pub replaces_journal_id: Option<Uuid>,
    pub amendment_reason: Option<String>,
    pub idempotency_key: Option<String>,
    pub posted_at: Option<Timestamp>,
    pub posted_by: Option<i64>,
    pub voided_at: Option<Timestamp>,
    pub voided_by: Option<i64>,
    pub created_by: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct JournalLine {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub journal_header_id: Uuid,
    pub line_number: i32,
    pub account_id: Uuid,
    pub description: Option<String>,
    pub debit: Decimal,
    pub credit: Decimal,
    pub currency_code: String,
    pub exchange_rate: Decimal,
    pub foreign_debit: Decimal,
    pub foreign_credit: Decimal,
    pub party_id: Option<Uuid>,
    pub tax_code_id: Option<Uuid>,
    pub dimension_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Reconciliation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub financial_account_id: Uuid,
    pub statement_start_date: Date,
    pub statement_end_date: Date,
    pub beginning_balance: Decimal,
    pub statement_ending_balance: Decimal,
    pub cleared_balance: Option<Decimal>,
    pub uncleared_total: Option<Decimal>,
    pub status: String,
    pub completed_at: Option<Timestamp>,
    pub completed_by: Option<i64>,
    pub reopened_at: Option<Timestamp>,
    pub reopened_by: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct StatementLine {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub reconciliation_id: Uuid,
    pub transaction_date: Date,
    pub description: String,
    pub reference: Option<String>,
    pub amount: Decimal,
    pub external_id: Option<String>,
    pub is_ignored: bool,
    pub bbox: Option<serde_json::Value>,
    pub page: Option<i32>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct ReconciliationMatch {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub reconciliation_id: Uuid,
    pub statement_line_id: Uuid,
    pub journal_line_id: Uuid,
    pub matched_amount: Decimal,
    pub matched_by: Option<i64>,
    pub created_at: Timestamp,
}
