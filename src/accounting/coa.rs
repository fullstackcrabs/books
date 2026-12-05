use std::collections::HashMap;
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};

use crate::accounting::money::normalize_currency;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoaPreset {
    PhilippinesSmb,
    GeneralSmallBusiness,
}

impl CoaPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PhilippinesSmb => "philippines_smb",
            Self::GeneralSmallBusiness => "general_small_business",
        }
    }
}

impl FromStr for CoaPreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "philippines_smb" => Ok(Self::PhilippinesSmb),
            "general_small_business" => Ok(Self::GeneralSmallBusiness),
            other => Err(format!("unknown COA preset: {other}")),
        }
    }
}

struct AccountSpec {
    number: &'static str,
    name: &'static str,
    account_type: &'static str,
    subtype: &'static str,
    normal_balance: &'static str,
    is_system: bool,
    bir_income_category: Option<&'static str>,
    vat_classification: Option<&'static str>,
    is_vat_exempt: bool,
    default_atc_code: Option<&'static str>,
}

struct MappingSpec {
    mapping_type: &'static str,
    source_key: &'static str,
    account_number: &'static str,
}

const COMMON_ACCOUNTS: &[AccountSpec] = &[
    AccountSpec {
        number: "10100",
        name: "Cash on Hand",
        account_type: "asset",
        subtype: "cash",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "10200",
        name: "Cash in Bank",
        account_type: "asset",
        subtype: "bank",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "11000",
        name: "Accounts Receivable",
        account_type: "asset",
        subtype: "accounts_receivable",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "12000",
        name: "Input VAT Receivable",
        account_type: "asset",
        subtype: "tax_asset",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: None,
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "20100",
        name: "Accounts Payable",
        account_type: "liability",
        subtype: "accounts_payable",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "21100",
        name: "Output VAT Payable",
        account_type: "liability",
        subtype: "tax_liability",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "21200",
        name: "Expanded Withholding Tax Payable",
        account_type: "liability",
        subtype: "tax_liability",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: Some("WC120"),
    },
    AccountSpec {
        number: "30100",
        name: "Owner's Capital",
        account_type: "equity",
        subtype: "owner_equity",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "30200",
        name: "Retained Earnings",
        account_type: "equity",
        subtype: "retained_earnings",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "40100",
        name: "Sales Revenue - Vatable",
        account_type: "revenue",
        subtype: "sales",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: Some("sales_of_goods_and_services"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "40200",
        name: "Service Revenue",
        account_type: "revenue",
        subtype: "service_revenue",
        normal_balance: "credit",
        is_system: false,
        bir_income_category: Some("professional_and_service_fees"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "40300",
        name: "VAT-Exempt Sales",
        account_type: "revenue",
        subtype: "exempt_sales",
        normal_balance: "credit",
        is_system: false,
        bir_income_category: Some("exempt_sales"),
        vat_classification: Some("vat_exempt"),
        is_vat_exempt: true,
        default_atc_code: None,
    },
    AccountSpec {
        number: "50100",
        name: "Cost of Goods Sold",
        account_type: "cost_of_revenue",
        subtype: "cogs",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: Some("cost_of_sales"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: Some("WC158"),
    },
    AccountSpec {
        number: "60100",
        name: "Operating Expenses",
        account_type: "expense",
        subtype: "operating_expense",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: Some("operating_expenses"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "60200",
        name: "Rent Expense",
        account_type: "expense",
        subtype: "rent",
        normal_balance: "debit",
        is_system: false,
        bir_income_category: Some("rent_expense"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: Some("WC100"),
    },
    AccountSpec {
        number: "60300",
        name: "Professional Fees Expense",
        account_type: "expense",
        subtype: "professional_fees",
        normal_balance: "debit",
        is_system: false,
        bir_income_category: Some("professional_fees"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: Some("WI010"),
    },
    AccountSpec {
        number: "60400",
        name: "Utilities & Communications",
        account_type: "expense",
        subtype: "utilities",
        normal_balance: "debit",
        is_system: false,
        bir_income_category: Some("utilities_expense"),
        vat_classification: Some("vatable"),
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "70100",
        name: "Foreign Exchange Gain",
        account_type: "other_income",
        subtype: "fx_gain",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: Some("other_taxable_income"),
        vat_classification: Some("non_vat"),
        is_vat_exempt: true,
        default_atc_code: None,
    },
    AccountSpec {
        number: "80100",
        name: "Foreign Exchange Loss",
        account_type: "other_expense",
        subtype: "fx_loss",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: Some("other_deductible_expense"),
        vat_classification: Some("non_vat"),
        is_vat_exempt: true,
        default_atc_code: None,
    },
];

const PHILIPPINES_EXTRA_ACCOUNTS: &[AccountSpec] = &[
    AccountSpec {
        number: "12100",
        name: "Creditable Withholding Tax (Form 2307)",
        account_type: "asset",
        subtype: "cwt_asset",
        normal_balance: "debit",
        is_system: true,
        bir_income_category: None,
        vat_classification: None,
        is_vat_exempt: false,
        default_atc_code: None,
    },
    AccountSpec {
        number: "21300",
        name: "Percentage Tax Payable",
        account_type: "liability",
        subtype: "tax_liability",
        normal_balance: "credit",
        is_system: true,
        bir_income_category: None,
        vat_classification: Some("non_vat"),
        is_vat_exempt: false,
        default_atc_code: Some("PT010"),
    },
];

const CORE_MAPPINGS: &[MappingSpec] = &[
    MappingSpec {
        mapping_type: "core",
        source_key: "default_cash",
        account_number: "10100",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "default_bank",
        account_number: "10200",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "accounts_receivable",
        account_number: "11000",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "accounts_payable",
        account_number: "20100",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "owner_equity",
        account_number: "30100",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "retained_earnings",
        account_number: "30200",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "default_revenue",
        account_number: "40100",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "default_cogs",
        account_number: "50100",
    },
    MappingSpec {
        mapping_type: "core",
        source_key: "default_expense",
        account_number: "60100",
    },
    MappingSpec {
        mapping_type: "fx",
        source_key: "fx_gain",
        account_number: "70100",
    },
    MappingSpec {
        mapping_type: "fx",
        source_key: "fx_loss",
        account_number: "80100",
    },
];

const PHILIPPINES_TAX_MAPPINGS: &[MappingSpec] = &[
    MappingSpec {
        mapping_type: "tax",
        source_key: "input_vat",
        account_number: "12000",
    },
    MappingSpec {
        mapping_type: "tax",
        source_key: "output_vat",
        account_number: "21100",
    },
    MappingSpec {
        mapping_type: "tax",
        source_key: "withholding_tax_payable",
        account_number: "21200",
    },
];

/// Applies a COA preset idempotently without deleting existing workspace accounts.
pub async fn apply_coa_preset(
    workspace_id: Uuid,
    currency_code: &str,
    preset: CoaPreset,
) -> laravel::Result<usize> {
    let currency = normalize_currency(currency_code)?;
    let include_ph_tax = preset == CoaPreset::PhilippinesSmb;

    let mut specs: Vec<&AccountSpec> = COMMON_ACCOUNTS.iter().collect();
    if include_ph_tax {
        specs.extend(PHILIPPINES_EXTRA_ACCOUNTS.iter());
    }

    let mut number_to_id: HashMap<&str, Uuid> = HashMap::new();

    for spec in &specs {
        let existing_id: Option<Uuid> = db::query!(
            "SELECT id FROM accounts
             WHERE workspace_id = {workspace_id} AND account_number = {spec.number}"
        )
        .scalar()
        .await?;

        let account_id = if let Some(id) = existing_id {
            id
        } else {
            let id = str::uuid();
            let bir_income_category = if include_ph_tax {
                spec.bir_income_category
            } else {
                None
            };
            let vat_classification = if include_ph_tax {
                spec.vat_classification
            } else {
                None
            };
            let is_vat_exempt = if include_ph_tax {
                spec.is_vat_exempt
            } else {
                false
            };
            let default_atc_code = if include_ph_tax {
                spec.default_atc_code
            } else {
                None
            };

            db::query!(
                "INSERT INTO accounts (
                     id, workspace_id, account_number, name, account_type, subtype,
                     normal_balance, currency_code, is_system, is_active,
                     bir_income_category, vat_classification, is_vat_exempt, default_atc_code
                 )
                 VALUES (
                     {id}, {workspace_id}, {spec.number}, {spec.name}, {spec.account_type},
                     {spec.subtype}, {spec.normal_balance}, {currency}, {spec.is_system}, true,
                     {bir_income_category}, {vat_classification}, {is_vat_exempt},
                     {default_atc_code}
                 )"
            )
            .insert()
            .await?;
            id
        };

        number_to_id.insert(spec.number, account_id);
    }

    let mut mappings: Vec<&MappingSpec> = CORE_MAPPINGS.iter().collect();
    if include_ph_tax {
        mappings.extend(PHILIPPINES_TAX_MAPPINGS.iter());
    }

    for mapping in mappings {
        let Some(&account_id) = number_to_id.get(mapping.account_number) else {
            return Err(laravel::Error::msg(format!(
                "COA preset {} failed to resolve required mapping {}:{} -> {}",
                preset.as_str(),
                mapping.mapping_type,
                mapping.source_key,
                mapping.account_number
            )));
        };

        let id = str::uuid();
        db::query!(
            "INSERT INTO category_mappings (id, workspace_id, mapping_type, source_key, account_id)
             VALUES ({id}, {workspace_id}, {mapping.mapping_type}, {mapping.source_key}, {account_id})
             ON CONFLICT (workspace_id, mapping_type, source_key) DO NOTHING"
        )
        .insert()
        .await?;
    }

    let preset_name = preset.as_str();
    db::query!(
        "UPDATE workspaces SET coa_preset = {preset_name}, updated_at = now()
         WHERE id = {workspace_id}"
    )
    .update()
    .await?;

    Ok(specs.len())
}

struct TaxCodeSpec {
    code: &'static str,
    name: &'static str,
    tax_type: &'static str,
    atc_code: Option<&'static str>,
    rate: &'static str,
    vat_classification: Option<&'static str>,
    account_number: Option<&'static str>,
}

const PH_BIR_TAX_CODES: &[TaxCodeSpec] = &[
    TaxCodeSpec {
        code: "VAT-12",
        name: "12% Standard VAT",
        tax_type: "vat",
        atc_code: None,
        rate: "0.120000",
        vat_classification: Some("vatable"),
        account_number: Some("21100"),
    },
    TaxCodeSpec {
        code: "VAT-ZERO",
        name: "0% Zero-Rated VAT",
        tax_type: "vat",
        atc_code: None,
        rate: "0.000000",
        vat_classification: Some("zero_rated"),
        account_number: None,
    },
    TaxCodeSpec {
        code: "VAT-EXEMPT",
        name: "VAT-Exempt",
        tax_type: "vat",
        atc_code: None,
        rate: "0.000000",
        vat_classification: Some("vat_exempt"),
        account_number: None,
    },
    TaxCodeSpec {
        code: "NON-VAT-3",
        name: "3% Percentage Tax (Non-VAT)",
        tax_type: "percentage",
        atc_code: Some("PT010"),
        rate: "0.030000",
        vat_classification: Some("non_vat"),
        account_number: Some("21300"),
    },
    TaxCodeSpec {
        code: "EWT-WI010",
        name: "5% Professional Fees EWT (Individual)",
        tax_type: "ewt",
        atc_code: Some("WI010"),
        rate: "0.050000",
        vat_classification: None,
        account_number: Some("21200"),
    },
    TaxCodeSpec {
        code: "EWT-WC100",
        name: "5% Rental EWT (Corporate)",
        tax_type: "ewt",
        atc_code: Some("WC100"),
        rate: "0.050000",
        vat_classification: None,
        account_number: Some("21200"),
    },
    TaxCodeSpec {
        code: "EWT-WC120",
        name: "2% Contractors & Services EWT",
        tax_type: "ewt",
        atc_code: Some("WC120"),
        rate: "0.020000",
        vat_classification: None,
        account_number: Some("21200"),
    },
    TaxCodeSpec {
        code: "EWT-WC158",
        name: "1% Top Withholding Agents - Goods",
        tax_type: "ewt",
        atc_code: Some("WC158"),
        rate: "0.010000",
        vat_classification: None,
        account_number: Some("21200"),
    },
    TaxCodeSpec {
        code: "EWT-WC160",
        name: "2% Top Withholding Agents - Services",
        tax_type: "ewt",
        atc_code: Some("WC160"),
        rate: "0.020000",
        vat_classification: None,
        account_number: Some("21200"),
    },
];

pub async fn seed_ph_bir_tax_codes(workspace_id: Uuid) -> laravel::Result<usize> {
    for spec in PH_BIR_TAX_CODES {
        let account_id: Option<Uuid> = if let Some(num) = spec.account_number {
            db::query!(
                "SELECT id FROM accounts
                 WHERE workspace_id = {workspace_id} AND account_number = {num}"
            )
            .scalar()
            .await?
        } else {
            None
        };

        let id = str::uuid();
        let rate = Decimal::from_str(spec.rate).map_err(|e| laravel::Error::msg(format!("invalid tax rate: {e}")))?;

        db::query!(
            "INSERT INTO tax_codes (
                 id, workspace_id, code, name, tax_type, atc_code, rate,
                 vat_classification, account_id, is_active
             )
             VALUES (
                 {id}, {workspace_id}, {spec.code}, {spec.name}, {spec.tax_type},
                 {spec.atc_code}, {rate}, {spec.vat_classification}, {account_id}, true
             )
             ON CONFLICT (workspace_id, code) DO NOTHING"
        )
        .insert()
        .await?;
    }

    Ok(PH_BIR_TAX_CODES.len())
}
