use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::accounting::money::normalize_currency;
use crate::events::{AccountUpdated, CategoryMappingUpdated, now_iso8601};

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

    pub fn label(self) -> &'static str {
        match self {
            Self::PhilippinesSmb => "Philippines SMB (BIR Ready)",
            Self::GeneralSmallBusiness => "General Small Business",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetSummary {
    pub id: &'static str,
    pub version: u32,
    pub label: &'static str,
    pub description: &'static str,
    pub industries: &'static [&'static str],
    pub account_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetCatalog {
    pub applied_preset_id: Option<String>,
    pub recommended_preset_id: &'static str,
    pub presets: Vec<CoaPresetSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetPlannedCreate {
    pub name: String,
    pub account_number: String,
    pub account_type: String,
    pub subtype: Option<String>,
    pub renumbered_from: Option<String>,
    pub synthesized_for: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetPlannedReuse {
    pub name: String,
    pub account_number: Option<String>,
    pub matched_by: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetPlannedFillSubtype {
    pub name: String,
    pub subtype: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetPlannedMap {
    pub mapping_type: String,
    pub source_key: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetConflict {
    pub account_number: String,
    pub existing_account_type: String,
    pub preset_account_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetPreview {
    pub preset_id: String,
    pub preset_label: String,
    pub plan_hash: String,
    pub is_noop: bool,
    pub will_create: Vec<CoaPresetPlannedCreate>,
    pub will_reuse: Vec<CoaPresetPlannedReuse>,
    pub will_fill_subtype: Vec<CoaPresetPlannedFillSubtype>,
    pub will_map: Vec<CoaPresetPlannedMap>,
    pub keeps_existing_mappings: usize,
    pub conflicts: Vec<CoaPresetConflict>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoaPresetApplyResult {
    pub created: usize,
    pub mappings_written: usize,
    pub preset_id: String,
}

pub fn preset_catalog(applied_preset_id: Option<&str>, functional_currency: &str) -> CoaPresetCatalog {
    let ph_count = COMMON_ACCOUNTS.len() + PHILIPPINES_EXTRA_ACCOUNTS.len();
    let gen_count = COMMON_ACCOUNTS.len();
    CoaPresetCatalog {
        applied_preset_id: applied_preset_id.map(ToString::to_string),
        recommended_preset_id: if functional_currency == "PHP" {
            CoaPreset::PhilippinesSmb.as_str()
        } else {
            CoaPreset::GeneralSmallBusiness.as_str()
        },
        presets: vec![
            CoaPresetSummary {
                id: CoaPreset::PhilippinesSmb.as_str(),
                version: 1,
                label: CoaPreset::PhilippinesSmb.label(),
                description: "5-digit Philippine SMB chart of accounts with BIR VAT, EWT, and Percentage Tax mappings.",
                industries: &["Services", "Retail", "Consulting", "Agency"],
                account_count: ph_count,
            },
            CoaPresetSummary {
                id: CoaPreset::GeneralSmallBusiness.as_str(),
                version: 1,
                label: CoaPreset::GeneralSmallBusiness.label(),
                description: "Clean international small-business chart of accounts for any functional currency.",
                industries: &["General", "SaaS", "Services"],
                account_count: gen_count,
            },
        ],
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
pub async fn apply_coa_preset(workspace_id: Uuid, currency_code: &str, preset: CoaPreset) -> laravel::Result<usize> {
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
            let bir_income_category = if include_ph_tax { spec.bir_income_category } else { None };
            let vat_classification = if include_ph_tax { spec.vat_classification } else { None };
            let is_vat_exempt = if include_ph_tax { spec.is_vat_exempt } else { false };
            let default_atc_code = if include_ph_tax { spec.default_atc_code } else { None };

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

#[derive(Debug, Clone, laravel::db::FromRow)]
struct ExistingAccountRow {
    id: Uuid,
    account_number: String,
    name: String,
    account_type: String,
    subtype: Option<String>,
    is_active: bool,
}

#[derive(Debug, Clone, laravel::db::FromRow)]
struct ExistingMappingRow {
    mapping_type: String,
    source_key: String,
}

struct PlannedPresetInternal {
    preview: CoaPresetPreview,
    create_specs: Vec<(usize, String)>,
    fill_subtype_ids: Vec<(Uuid, String)>,
    resolved_spec_accounts: HashMap<&'static str, PlannedAccountTarget>,
    mappings_to_write: Vec<&'static MappingSpec>,
}

enum PlannedAccountTarget {
    Existing(Uuid),
    NewNumber(String),
}

fn allocate_non_conflicting_number(base: &str, used: &mut HashSet<String>) -> String {
    if let Ok(mut num) = base.parse::<u64>() {
        loop {
            num += 1;
            let candidate = num.to_string();
            if candidate.len() <= 20 && !used.contains(&candidate) {
                used.insert(candidate.clone());
                return candidate;
            }
        }
    }
    let mut suffix = 1u32;
    loop {
        let candidate = format!("{base}-{suffix}");
        if candidate.len() <= 20 && !used.contains(&candidate) {
            used.insert(candidate.clone());
            return candidate;
        }
        suffix += 1;
    }
}

async fn build_preset_plan(
    workspace_id: Uuid,
    preset: CoaPreset,
    on_conflict: &str,
) -> laravel::Result<PlannedPresetInternal> {
    if !matches!(on_conflict, "renumber" | "skip" | "error") {
        return Err(laravel::Error::msg(format!(
            "Invalid on_conflict option '{on_conflict}'; expected renumber, skip, or error"
        )));
    }

    let include_ph_tax = preset == CoaPreset::PhilippinesSmb;
    let mut specs: Vec<&'static AccountSpec> = COMMON_ACCOUNTS.iter().collect();
    if include_ph_tax {
        specs.extend(PHILIPPINES_EXTRA_ACCOUNTS.iter());
    }

    let existing_accounts: Vec<ExistingAccountRow> = db::query!(
        "SELECT id, account_number, name, account_type, subtype, is_active
         FROM accounts
         WHERE workspace_id = {workspace_id}
         ORDER BY account_number ASC"
    )
    .select_as()
    .await?;

    let existing_mappings: Vec<ExistingMappingRow> = db::query!(
        "SELECT mapping_type, source_key
         FROM category_mappings
         WHERE workspace_id = {workspace_id}"
    )
    .select_as()
    .await?;

    let by_number: HashMap<&str, &ExistingAccountRow> = existing_accounts
        .iter()
        .map(|a| (a.account_number.as_str(), a))
        .collect();
    let mut by_name_and_type: HashMap<(String, &str), &ExistingAccountRow> = HashMap::new();
    for acc in &existing_accounts {
        if acc.is_active {
            by_name_and_type
                .entry((acc.name.to_lowercase(), acc.account_type.as_str()))
                .or_insert(acc);
        }
    }

    let mut used_numbers: HashSet<String> = existing_accounts.iter().map(|a| a.account_number.clone()).collect();
    let existing_mapping_set: HashSet<(String, String)> = existing_mappings
        .into_iter()
        .map(|m| (m.mapping_type, m.source_key))
        .collect();

    let mut will_create = Vec::new();
    let mut will_reuse = Vec::new();
    let mut will_fill_subtype = Vec::new();
    let mut conflicts = Vec::new();
    let mut warnings = Vec::new();
    let mut create_specs = Vec::new();
    let mut fill_subtype_ids = Vec::new();
    let mut resolved_spec_accounts: HashMap<&'static str, PlannedAccountTarget> = HashMap::new();

    for (idx, spec) in specs.iter().enumerate() {
        if let Some(existing) = by_number.get(spec.number) {
            if existing.account_type == spec.account_type {
                will_reuse.push(CoaPresetPlannedReuse {
                    name: existing.name.clone(),
                    account_number: Some(existing.account_number.clone()),
                    matched_by: "number".into(),
                });
                if existing.subtype.as_deref().is_none_or(|s| s.trim().is_empty()) && !spec.subtype.is_empty() {
                    will_fill_subtype.push(CoaPresetPlannedFillSubtype {
                        name: existing.name.clone(),
                        subtype: spec.subtype.to_string(),
                    });
                    fill_subtype_ids.push((existing.id, spec.subtype.to_string()));
                }
                resolved_spec_accounts.insert(spec.number, PlannedAccountTarget::Existing(existing.id));
            } else if let Some(named) = by_name_and_type.get(&(spec.name.to_lowercase(), spec.account_type)) {
                will_reuse.push(CoaPresetPlannedReuse {
                    name: named.name.clone(),
                    account_number: Some(named.account_number.clone()),
                    matched_by: "name".into(),
                });
                if named.subtype.as_deref().is_none_or(|s| s.trim().is_empty()) && !spec.subtype.is_empty() {
                    will_fill_subtype.push(CoaPresetPlannedFillSubtype {
                        name: named.name.clone(),
                        subtype: spec.subtype.to_string(),
                    });
                    fill_subtype_ids.push((named.id, spec.subtype.to_string()));
                }
                resolved_spec_accounts.insert(spec.number, PlannedAccountTarget::Existing(named.id));
            } else {
                conflicts.push(CoaPresetConflict {
                    account_number: spec.number.to_string(),
                    existing_account_type: existing.account_type.clone(),
                    preset_account_type: spec.account_type.to_string(),
                });
                match on_conflict {
                    "renumber" => {
                        let new_num = allocate_non_conflicting_number(spec.number, &mut used_numbers);
                        will_create.push(CoaPresetPlannedCreate {
                            name: spec.name.to_string(),
                            account_number: new_num.clone(),
                            account_type: spec.account_type.to_string(),
                            subtype: Some(spec.subtype.to_string()),
                            renumbered_from: Some(spec.number.to_string()),
                            synthesized_for: None,
                        });
                        create_specs.push((idx, new_num.clone()));
                        resolved_spec_accounts.insert(spec.number, PlannedAccountTarget::NewNumber(new_num));
                    }
                    "skip" => {
                        warnings.push(format!(
                            "Skipped {} ({}): account number {} is already used by {}",
                            spec.name, spec.account_type, spec.number, existing.account_type
                        ));
                    }
                    _ => {
                        return Err(laravel::Error::msg(format!(
                            "Account number {} conflicts with existing {} account '{}'",
                            spec.number, existing.account_type, existing.name
                        )));
                    }
                }
            }
        } else if let Some(existing) = by_name_and_type.get(&(spec.name.to_lowercase(), spec.account_type)) {
            will_reuse.push(CoaPresetPlannedReuse {
                name: existing.name.clone(),
                account_number: Some(existing.account_number.clone()),
                matched_by: "name".into(),
            });
            if existing.subtype.as_deref().is_none_or(|s| s.trim().is_empty()) && !spec.subtype.is_empty() {
                will_fill_subtype.push(CoaPresetPlannedFillSubtype {
                    name: existing.name.clone(),
                    subtype: spec.subtype.to_string(),
                });
                fill_subtype_ids.push((existing.id, spec.subtype.to_string()));
            }
            resolved_spec_accounts.insert(spec.number, PlannedAccountTarget::Existing(existing.id));
        } else {
            used_numbers.insert(spec.number.to_string());
            will_create.push(CoaPresetPlannedCreate {
                name: spec.name.to_string(),
                account_number: spec.number.to_string(),
                account_type: spec.account_type.to_string(),
                subtype: Some(spec.subtype.to_string()),
                renumbered_from: None,
                synthesized_for: None,
            });
            create_specs.push((idx, spec.number.to_string()));
            resolved_spec_accounts.insert(spec.number, PlannedAccountTarget::NewNumber(spec.number.to_string()));
        }
    }

    let mut mappings: Vec<&'static MappingSpec> = CORE_MAPPINGS.iter().collect();
    if include_ph_tax {
        mappings.extend(PHILIPPINES_TAX_MAPPINGS.iter());
    }

    let mut will_map = Vec::new();
    let mut keeps_existing_mappings = 0usize;
    let mut mappings_to_write = Vec::new();

    for mapping in mappings {
        if existing_mapping_set.contains(&(mapping.mapping_type.to_string(), mapping.source_key.to_string())) {
            keeps_existing_mappings += 1;
        } else if resolved_spec_accounts.contains_key(mapping.account_number) {
            will_map.push(CoaPresetPlannedMap {
                mapping_type: mapping.mapping_type.to_string(),
                source_key: mapping.source_key.to_string(),
                source: "preset".into(),
            });
            mappings_to_write.push(mapping);
        } else {
            warnings.push(format!(
                "Cannot set mapping {}:{} because account {} was skipped",
                mapping.mapping_type, mapping.source_key, mapping.account_number
            ));
        }
    }

    let is_noop = will_create.is_empty() && will_fill_subtype.is_empty() && will_map.is_empty();

    let hash_payload = serde_json::json!({
        "preset_id": preset.as_str(),
        "on_conflict": on_conflict,
        "will_create": &will_create,
        "will_reuse": &will_reuse,
        "will_fill_subtype": &will_fill_subtype,
        "will_map": &will_map,
        "keeps_existing_mappings": keeps_existing_mappings,
        "conflicts": &conflicts,
    });
    let mut hasher = Sha256::new();
    hasher.update(hash_payload.to_string().as_bytes());
    let plan_hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();

    let preview = CoaPresetPreview {
        preset_id: preset.as_str().to_string(),
        preset_label: preset.label().to_string(),
        plan_hash,
        is_noop,
        will_create,
        will_reuse,
        will_fill_subtype,
        will_map,
        keeps_existing_mappings,
        conflicts,
        warnings,
    };

    Ok(PlannedPresetInternal {
        preview,
        create_specs,
        fill_subtype_ids,
        resolved_spec_accounts,
        mappings_to_write,
    })
}

pub async fn preview_coa_preset(
    workspace_id: Uuid,
    preset: CoaPreset,
    on_conflict: &str,
) -> laravel::Result<CoaPresetPreview> {
    let plan = build_preset_plan(workspace_id, preset, on_conflict).await?;
    Ok(plan.preview)
}

pub async fn apply_coa_preset_with_options(
    workspace_id: Uuid,
    currency_code: &str,
    preset: CoaPreset,
    expected_plan_hash: Option<&str>,
    on_conflict: &str,
) -> laravel::Result<CoaPresetApplyResult> {
    let currency = normalize_currency(currency_code)?;

    // Lock the workspace row so concurrent preset applications serialize.
    let _: Option<Uuid> = db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR UPDATE")
        .scalar()
        .await?;

    let plan = build_preset_plan(workspace_id, preset, on_conflict).await?;
    if let Some(expected) = expected_plan_hash
        && !expected.trim().is_empty()
        && expected.trim() != plan.preview.plan_hash
    {
        return Err(laravel::Error::msg(
            "plan_hash mismatch: chart of accounts changed since preview; please preview again",
        ));
    }

    let include_ph_tax = preset == CoaPreset::PhilippinesSmb;
    let mut specs: Vec<&'static AccountSpec> = COMMON_ACCOUNTS.iter().collect();
    if include_ph_tax {
        specs.extend(PHILIPPINES_EXTRA_ACCOUNTS.iter());
    }

    let mut created_by_number: HashMap<String, Uuid> = HashMap::new();
    for (spec_idx, assigned_number) in &plan.create_specs {
        let spec = specs[*spec_idx];
        let id = str::uuid();
        let bir_income_category = if include_ph_tax { spec.bir_income_category } else { None };
        let vat_classification = if include_ph_tax { spec.vat_classification } else { None };
        let is_vat_exempt = if include_ph_tax { spec.is_vat_exempt } else { false };
        let default_atc_code = if include_ph_tax { spec.default_atc_code } else { None };

        db::query!(
            "INSERT INTO accounts (
                 id, workspace_id, account_number, name, account_type, subtype,
                 normal_balance, currency_code, is_system, is_active,
                 bir_income_category, vat_classification, is_vat_exempt, default_atc_code
             )
             VALUES (
                 {id}, {workspace_id}, {assigned_number}, {spec.name}, {spec.account_type},
                 {spec.subtype}, {spec.normal_balance}, {currency}, {spec.is_system}, true,
                 {bir_income_category}, {vat_classification}, {is_vat_exempt},
                 {default_atc_code}
             )"
        )
        .insert()
        .await?;

        created_by_number.insert(assigned_number.clone(), id);
    }

    for (acc_id, subtype) in &plan.fill_subtype_ids {
        db::query!(
            "UPDATE accounts
             SET subtype = {subtype}, updated_at = now()
             WHERE id = {acc_id} AND workspace_id = {workspace_id}
               AND (subtype IS NULL OR BTRIM(subtype) = '')"
        )
        .update()
        .await?;
    }

    let mut mappings_written = 0usize;
    let mut last_mapping: Option<(Uuid, String, String, Uuid)> = None;
    for mapping in &plan.mappings_to_write {
        let account_id = match plan.resolved_spec_accounts.get(mapping.account_number) {
            Some(PlannedAccountTarget::Existing(id)) => *id,
            Some(PlannedAccountTarget::NewNumber(num)) => match created_by_number.get(num) {
                Some(id) => *id,
                None => continue,
            },
            None => continue,
        };

        let id = str::uuid();
        let inserted = db::query!(
            "INSERT INTO category_mappings (id, workspace_id, mapping_type, source_key, account_id)
             VALUES ({id}, {workspace_id}, {mapping.mapping_type}, {mapping.source_key}, {account_id})
             ON CONFLICT (workspace_id, mapping_type, source_key) DO NOTHING"
        )
        .insert()
        .await?;
        if inserted.rows_affected() > 0 {
            mappings_written += 1;
            last_mapping = Some((
                id,
                mapping.mapping_type.to_string(),
                mapping.source_key.to_string(),
                account_id,
            ));
        }
    }

    let preset_name = preset.as_str();
    db::query!(
        "UPDATE workspaces SET coa_preset = {preset_name}, updated_at = now()
         WHERE id = {workspace_id}"
    )
    .update()
    .await?;

    if include_ph_tax {
        seed_ph_bir_tax_codes(workspace_id).await?;
    }

    if let Some(&first_account_id) = created_by_number
        .values()
        .next()
        .or_else(|| plan.fill_subtype_ids.first().map(|(id, _)| id))
    {
        AccountUpdated {
            workspace_id,
            account_id: first_account_id,
            action: "preset_applied".into(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;
    }

    if let Some((mapping_id, mapping_type, source_key, account_id)) = last_mapping {
        CategoryMappingUpdated {
            workspace_id,
            mapping_id,
            mapping_type,
            source_key,
            account_id,
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;
    }

    Ok(CoaPresetApplyResult {
        created: created_by_number.len(),
        mappings_written,
        preset_id: preset_name.to_string(),
    })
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
