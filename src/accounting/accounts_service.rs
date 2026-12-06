use std::collections::{HashMap, HashSet};

use laravel::db;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};

use crate::accounting::money::normalize_currency;
use crate::events::{AccountUpdated, CategoryMappingUpdated, now_iso8601};
use crate::models::{Account, CategoryMapping};

const MAX_ACCOUNT_HIERARCHY_DEPTH: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAccountInput {
    pub parent_id: Option<Uuid>,
    pub account_number: String,
    pub name: String,
    pub account_type: String,
    pub subtype: Option<String>,
    pub currency_code: Option<String>,
    pub description: Option<String>,
    pub bir_income_category: Option<String>,
    pub vat_classification: Option<String>,
    pub is_vat_exempt: bool,
    pub default_atc_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, laravel::validation::Validate)]
pub struct ImportAccountRowInput {
    pub name: String,
    #[serde(default)]
    pub account_number: Option<String>,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub parent_name: Option<String>,
    #[serde(default)]
    pub parent_account_number: Option<String>,
    pub account_type: String,
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub bir_income_category: Option<String>,
    #[serde(default)]
    pub vat_classification: Option<String>,
    #[serde(default)]
    pub is_vat_exempt: bool,
    #[serde(default)]
    pub default_atc_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateAccountInput {
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub subtype: Option<String>,
    pub description: Option<String>,
    pub bir_income_category: Option<String>,
    pub vat_classification: Option<String>,
    pub is_vat_exempt: bool,
    pub default_atc_code: Option<String>,
}

pub fn normal_balance_for_type(account_type: &str) -> laravel::Result<&'static str> {
    match account_type {
        "asset" | "cost_of_revenue" | "expense" | "other_expense" => Ok("debit"),
        "liability" | "equity" | "revenue" | "other_income" => Ok("credit"),
        other => Err(laravel::Error::msg(format!(
            "Invalid account_type '{other}'; expected one of asset, liability, equity, revenue, cost_of_revenue, expense, other_income, other_expense"
        ))),
    }
}

pub fn expected_account_type_for_mapping(mapping_type: &str, source_key: &str) -> Option<&'static str> {
    match (mapping_type, source_key) {
        ("core", "default_cash" | "default_bank" | "accounts_receivable") => Some("asset"),
        ("core", "accounts_payable") => Some("liability"),
        ("core", "retained_earnings" | "owner_equity" | "owners_equity" | "opening_balance_equity") => Some("equity"),
        ("core", "default_revenue") => Some("revenue"),
        ("core", "default_cogs") => Some("cost_of_revenue"),
        ("core", "default_expense") => Some("expense"),
        ("core" | "fx", "fx_gain") => Some("other_income"),
        ("core" | "fx", "fx_loss") => Some("other_expense"),
        ("tax", "input_vat" | "cwt_receivable" | "withholding_tax_receivable") => Some("asset"),
        ("tax", "output_vat" | "ewt_payable" | "withholding_tax_payable" | "percentage_tax_payable") => {
            Some("liability")
        }
        _ => None,
    }
}

pub struct AccountService;

impl AccountService {
    pub async fn list(workspace_id: Uuid) -> laravel::Result<Vec<Account>> {
        db::query!(
            "SELECT id, workspace_id, parent_id, account_number, name, account_type, subtype,
                    normal_balance, currency_code, description, is_system, is_active,
                    bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                    created_at, updated_at
             FROM accounts
             WHERE workspace_id = {workspace_id}
             ORDER BY account_number ASC"
        )
        .select_as()
        .await
    }

    pub async fn create(
        workspace_id: Uuid,
        functional_currency: &str,
        input: CreateAccountInput,
    ) -> laravel::Result<Account> {
        let normal_balance = normal_balance_for_type(&input.account_type)?;
        let currency = normalize_currency(input.currency_code.as_deref().unwrap_or(functional_currency))?;
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(laravel::Error::msg("Account name is required"));
        }

        if let Some(parent_id) = input.parent_id {
            Self::validate_parent(workspace_id, None, parent_id, &input.account_type).await?;
        }

        let requested_number = input.account_number.trim().to_string();
        let account_number = if requested_number.is_empty() {
            let existing = Self::list(workspace_id).await?;
            crate::accounting::category_activity::generate_next_account_number(
                &existing,
                input.parent_id,
                &input.account_type,
            )
        } else {
            if requested_number.chars().count() > 20 {
                return Err(laravel::Error::msg("Account number must be at most 20 characters"));
            }
            requested_number
        };

        let id = str::uuid();
        let parent_id = input.parent_id;
        let account_type = input.account_type;
        let subtype = input.subtype;
        let description = input.description;
        let bir_income_category = input.bir_income_category;
        let vat_classification = input.vat_classification;
        let is_vat_exempt = input.is_vat_exempt;
        let default_atc_code = input.default_atc_code;
        let account: Account = db::query!(
            "INSERT INTO accounts (
                 id, workspace_id, parent_id, account_number, name, account_type, subtype,
                 normal_balance, currency_code, description, is_system, is_active,
                 bir_income_category, vat_classification, is_vat_exempt, default_atc_code
             )
             VALUES (
                 {id}, {workspace_id}, {parent_id}, {account_number}, {name}, {account_type}, {subtype},
                 {normal_balance}, {currency}, {description}, FALSE, TRUE,
                 {bir_income_category}, {vat_classification}, {is_vat_exempt}, {default_atc_code}
             )
             RETURNING id, workspace_id, parent_id, account_number, name, account_type, subtype,
                       normal_balance, currency_code, description, is_system, is_active,
                       bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                       created_at, updated_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create account"))?;

        AccountUpdated {
            workspace_id,
            account_id: account.id,
            action: "created".into(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(account)
    }

    pub async fn import_atomic(
        workspace_id: Uuid,
        functional_currency: &str,
        rows: Vec<ImportAccountRowInput>,
    ) -> laravel::Result<Vec<Account>> {
        if rows.is_empty() {
            return Err(laravel::Error::msg("At least one account row is required"));
        }

        // Serialize concurrent chart-of-accounts mutations for this workspace.
        let _: Option<Uuid> = db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR UPDATE")
            .scalar()
            .await?;

        #[derive(laravel::db::FromRow)]
        struct ExistingRow {
            id: Uuid,
            account_number: String,
            name: String,
            account_type: String,
            is_active: bool,
        }

        let existing: Vec<ExistingRow> = db::query!(
            "SELECT id, account_number, name, account_type, is_active
             FROM accounts
             WHERE workspace_id = {workspace_id}"
        )
        .select_as()
        .await?;

        let mut known_by_number: HashMap<String, Uuid> =
            existing.iter().map(|a| (a.account_number.clone(), a.id)).collect();
        let mut known_by_name_and_type: HashMap<(String, String), Vec<(Uuid, bool)>> = HashMap::new();
        let mut known_by_name: HashMap<String, Vec<(Uuid, bool)>> = HashMap::new();
        for acc in &existing {
            known_by_name_and_type
                .entry((acc.name.to_lowercase(), acc.account_type.clone()))
                .or_default()
                .push((acc.id, acc.is_active));
            known_by_name
                .entry(acc.name.to_lowercase())
                .or_default()
                .push((acc.id, acc.is_active));
        }

        struct ValidatedRow {
            row_num: usize,
            account_number: String,
            name: String,
            account_type: String,
            normal_balance: &'static str,
            subtype: Option<String>,
            currency: String,
            description: Option<String>,
            is_active: bool,
            bir_income_category: Option<String>,
            vat_classification: Option<String>,
            is_vat_exempt: bool,
            default_atc_code: Option<String>,
            parent_id: Option<Uuid>,
            parent_account_number: Option<String>,
            parent_name: Option<String>,
        }

        let mut batch_numbers: HashSet<String> = HashSet::new();
        let mut pending: Vec<ValidatedRow> = Vec::with_capacity(rows.len());

        for (idx, row) in rows.into_iter().enumerate() {
            let row_num = idx + 1;
            let name = row.name.trim().to_string();
            if name.is_empty() || name.chars().count() > 160 {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: account name is required and must be at most 160 characters"
                )));
            }

            let account_number = row.account_number.as_deref().map(str::trim).unwrap_or("").to_string();
            if account_number.is_empty() || account_number.chars().count() > 20 {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: account_number is required and must be at most 20 characters"
                )));
            }
            if known_by_number.contains_key(&account_number) {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: account_number '{account_number}' already exists"
                )));
            }
            if !batch_numbers.insert(account_number.clone()) {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: duplicate account_number '{account_number}' in import batch"
                )));
            }

            let account_type = row.account_type.trim().to_lowercase();
            let normal_balance = normal_balance_for_type(&account_type)
                .map_err(|e| laravel::Error::msg(format!("Row {row_num}: {e}")))?;

            let currency = normalize_currency(row.currency_code.as_deref().unwrap_or(functional_currency))
                .map_err(|e| laravel::Error::msg(format!("Row {row_num}: {e}")))?;

            let is_active = match row.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => true,
                Some(s) if s.eq_ignore_ascii_case("active") => true,
                Some(s) if s.eq_ignore_ascii_case("deactivated") => false,
                Some(other) => {
                    return Err(laravel::Error::msg(format!(
                        "Row {row_num}: invalid status '{other}'; expected active or deactivated"
                    )));
                }
            };

            let vat_classification = row
                .vat_classification
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase);
            if let Some(ref vc) = vat_classification
                && !matches!(vc.as_str(), "vatable" | "vat_exempt" | "zero_rated" | "non_vat")
            {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: invalid vat_classification '{vc}'"
                )));
            }

            let default_atc_code = row
                .default_atc_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(ref atc) = default_atc_code
                && atc.chars().count() > 20
            {
                return Err(laravel::Error::msg(format!(
                    "Row {row_num}: default_atc_code must be at most 20 characters"
                )));
            }

            pending.push(ValidatedRow {
                row_num,
                account_number,
                name,
                account_type,
                normal_balance,
                subtype: row
                    .subtype
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                currency,
                description: row
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                is_active,
                bir_income_category: row
                    .bir_income_category
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                vat_classification,
                is_vat_exempt: row.is_vat_exempt,
                default_atc_code,
                parent_id: row.parent_id,
                parent_account_number: row
                    .parent_account_number
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                parent_name: row
                    .parent_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
            });
        }

        // Insert in dependency passes so in-batch parent/child rows resolve in any order.
        let mut created: Vec<Account> = Vec::with_capacity(pending.len());
        let mut remaining = pending;

        while !remaining.is_empty() {
            let mut next_remaining = Vec::new();
            let mut progressed = false;

            for item in remaining {
                let resolved_parent = if let Some(pid) = item.parent_id {
                    Some(pid)
                } else if let Some(ref pnum) = item.parent_account_number {
                    match known_by_number.get(pnum) {
                        Some(&pid) => Some(pid),
                        None => {
                            next_remaining.push(item);
                            continue;
                        }
                    }
                } else if let Some(ref pname) = item.parent_name {
                    let lower = pname.to_lowercase();
                    let resolve_unique = |candidates: &[(Uuid, bool)]| -> Option<Uuid> {
                        if candidates.len() == 1 {
                            return Some(candidates[0].0);
                        }
                        let active: Vec<Uuid> = candidates
                            .iter()
                            .filter(|(_, active)| *active)
                            .map(|(id, _)| *id)
                            .collect();
                        if active.len() == 1 { Some(active[0]) } else { None }
                    };
                    if let Some(ids) = known_by_name_and_type.get(&(lower.clone(), item.account_type.clone())) {
                        let Some(pid) = resolve_unique(ids) else {
                            return Err(laravel::Error::msg(format!(
                                "Row {}: ambiguous parent_name '{}'; multiple {} accounts share this name, specify parent_account_number",
                                item.row_num, pname, item.account_type
                            )));
                        };
                        Some(pid)
                    } else if let Some(ids) = known_by_name.get(&lower) {
                        let Some(pid) = resolve_unique(ids) else {
                            return Err(laravel::Error::msg(format!(
                                "Row {}: ambiguous parent_name '{}'; multiple accounts share this name, specify parent_account_number",
                                item.row_num, pname
                            )));
                        };
                        Some(pid)
                    } else {
                        next_remaining.push(item);
                        continue;
                    }
                } else {
                    None
                };

                if let Some(pid) = resolved_parent {
                    Self::validate_parent(workspace_id, None, pid, &item.account_type)
                        .await
                        .map_err(|e| laravel::Error::msg(format!("Row {}: {e}", item.row_num)))?;
                }

                let id = str::uuid();
                let account: Account = db::query!(
                    "INSERT INTO accounts (
                         id, workspace_id, parent_id, account_number, name, account_type, subtype,
                         normal_balance, currency_code, description, is_system, is_active,
                         bir_income_category, vat_classification, is_vat_exempt, default_atc_code
                     )
                     VALUES (
                         {id}, {workspace_id}, {resolved_parent}, {item.account_number}, {item.name},
                         {item.account_type}, {item.subtype}, {item.normal_balance}, {item.currency},
                         {item.description}, FALSE, {item.is_active}, {item.bir_income_category},
                         {item.vat_classification}, {item.is_vat_exempt}, {item.default_atc_code}
                     )
                     RETURNING id, workspace_id, parent_id, account_number, name, account_type, subtype,
                               normal_balance, currency_code, description, is_system, is_active,
                               bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                               created_at, updated_at"
                )
                .insert_returning_as()
                .await?
                .ok_or_else(|| laravel::Error::msg(format!("Row {}: failed to create account", item.row_num)))?;

                known_by_number.insert(account.account_number.clone(), account.id);
                known_by_name_and_type
                    .entry((account.name.to_lowercase(), account.account_type.clone()))
                    .or_default()
                    .push((account.id, account.is_active));
                known_by_name
                    .entry(account.name.to_lowercase())
                    .or_default()
                    .push((account.id, account.is_active));

                created.push(account);
                progressed = true;
            }

            if !progressed {
                let first = &next_remaining[0];
                let parent_ref = first
                    .parent_account_number
                    .as_deref()
                    .or(first.parent_name.as_deref())
                    .unwrap_or("(unknown)");
                return Err(laravel::Error::msg(format!(
                    "Row {}: parent account '{}' could not be resolved (missing or cyclic)",
                    first.row_num, parent_ref
                )));
            }

            remaining = next_remaining;
        }

        if let Some(first) = created.first() {
            AccountUpdated {
                workspace_id,
                account_id: first.id,
                action: "imported".into(),
                occurred_at: now_iso8601(),
            }
            .dispatch()
            .await?;
        }

        Ok(created)
    }

    pub async fn update(workspace_id: Uuid, account_id: Uuid, input: UpdateAccountInput) -> laravel::Result<Account> {
        let existing: Option<Account> = db::query!(
            "SELECT id, workspace_id, parent_id, account_number, name, account_type, subtype,
                    normal_balance, currency_code, description, is_system, is_active,
                    bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                    created_at, updated_at
             FROM accounts
             WHERE id = {account_id} AND workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?;

        let Some(existing) = existing else {
            return Err(laravel::Error::msg("Account not found"));
        };

        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(laravel::Error::msg("Account name cannot be empty"));
        }

        if let Some(parent_id) = input.parent_id {
            Self::validate_parent(workspace_id, Some(account_id), parent_id, &existing.account_type).await?;
        }

        let parent_id = input.parent_id;
        let subtype = input.subtype;
        let description = input.description;
        let bir_income_category = input.bir_income_category;
        let vat_classification = input.vat_classification;
        let is_vat_exempt = input.is_vat_exempt;
        let default_atc_code = input.default_atc_code;
        let account: Account = db::query!(
            "UPDATE accounts
             SET parent_id = {parent_id},
                 name = {name},
                 subtype = {subtype},
                 description = {description},
                 bir_income_category = {bir_income_category},
                 vat_classification = {vat_classification},
                 is_vat_exempt = {is_vat_exempt},
                 default_atc_code = {default_atc_code},
                 updated_at = now()
             WHERE id = {account_id} AND workspace_id = {workspace_id}
             RETURNING id, workspace_id, parent_id, account_number, name, account_type, subtype,
                       normal_balance, currency_code, description, is_system, is_active,
                       bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                       created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Account not found"))?;

        AccountUpdated {
            workspace_id,
            account_id: account.id,
            action: "updated".into(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(account)
    }

    /// Deactivates an account, refusing if it is a system account or if any live `category_mappings` row targets it.
    pub async fn deactivate(workspace_id: Uuid, account_id: Uuid) -> laravel::Result<Account> {
        let is_system: Option<bool> = db::query!(
            "SELECT is_system
             FROM accounts
             WHERE id = {account_id} AND workspace_id = {workspace_id}"
        )
        .scalar()
        .await?;

        let Some(is_system) = is_system else {
            return Err(laravel::Error::msg("Account not found"));
        };

        #[derive(laravel::db::FromRow)]
        struct MappingKeyRow {
            mapping_type: String,
            source_key: String,
        }

        let mappings: Vec<MappingKeyRow> = db::query!(
            "SELECT mapping_type, source_key
             FROM category_mappings
             WHERE workspace_id = {workspace_id} AND account_id = {account_id}
             ORDER BY mapping_type ASC, source_key ASC"
        )
        .select_as()
        .await?;

        if !mappings.is_empty() {
            let keys: Vec<String> = mappings
                .into_iter()
                .map(|m| format!("{}.{}", m.mapping_type, m.source_key))
                .collect();
            return Err(laravel::Error::msg(format!(
                "Cannot deactivate account targeted by active category mappings ({}); repoint them first",
                keys.join(", ")
            )));
        }

        if is_system {
            return Err(laravel::Error::msg("System accounts cannot be deactivated"));
        }

        let account: Account = db::query!(
            "UPDATE accounts
             SET is_active = FALSE, updated_at = now()
             WHERE id = {account_id} AND workspace_id = {workspace_id}
             RETURNING id, workspace_id, parent_id, account_number, name, account_type, subtype,
                       normal_balance, currency_code, description, is_system, is_active,
                       bir_income_category, vat_classification, is_vat_exempt, default_atc_code,
                       created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Account not found"))?;

        AccountUpdated {
            workspace_id,
            account_id: account.id,
            action: "deactivated".into(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(account)
    }

    async fn validate_parent(
        workspace_id: Uuid,
        self_id: Option<Uuid>,
        parent_id: Uuid,
        expected_type: &str,
    ) -> laravel::Result<()> {
        if self_id == Some(parent_id) {
            return Err(laravel::Error::msg("An account cannot be its own parent"));
        }

        #[derive(laravel::db::FromRow)]
        struct ParentRow {
            parent_id: Option<Uuid>,
            account_type: String,
        }

        let mut visited = HashSet::new();
        if let Some(id) = self_id {
            visited.insert(id);
        }

        let mut cursor = Some(parent_id);
        let mut depth = 0usize;

        while let Some(curr) = cursor {
            if !visited.insert(curr) {
                return Err(laravel::Error::msg("Account hierarchy cycle detected"));
            }
            depth += 1;
            if depth > MAX_ACCOUNT_HIERARCHY_DEPTH {
                return Err(laravel::Error::msg(format!(
                    "Account hierarchy depth exceeds maximum of {MAX_ACCOUNT_HIERARCHY_DEPTH}"
                )));
            }

            let row: Option<ParentRow> = db::query!(
                "SELECT parent_id, account_type
                 FROM accounts
                 WHERE id = {curr} AND workspace_id = {workspace_id}"
            )
            .select_one_as()
            .await?;

            let Some(row) = row else {
                return Err(laravel::Error::msg("Parent account does not exist in this workspace"));
            };

            if depth == 1 && row.account_type != expected_type {
                return Err(laravel::Error::msg(format!(
                    "Parent account type '{}' does not match child account type '{}'",
                    row.account_type, expected_type
                )));
            }

            cursor = row.parent_id;
        }

        Ok(())
    }
}

pub struct CategoryMappingService;

impl CategoryMappingService {
    pub async fn list(workspace_id: Uuid) -> laravel::Result<Vec<CategoryMapping>> {
        db::query!(
            "SELECT id, workspace_id, mapping_type, source_key, account_id, tax_code_id,
                    created_at, updated_at
             FROM category_mappings
             WHERE workspace_id = {workspace_id}
             ORDER BY mapping_type ASC, source_key ASC"
        )
        .select_as()
        .await
    }

    pub async fn update_mapping(
        workspace_id: Uuid,
        mapping_id: Uuid,
        account_id: Uuid,
        tax_code_id: Option<Uuid>,
    ) -> laravel::Result<CategoryMapping> {
        let existing: Option<CategoryMapping> = db::query!(
            "SELECT id, workspace_id, mapping_type, source_key, account_id, tax_code_id,
                    created_at, updated_at
             FROM category_mappings
             WHERE id = {mapping_id} AND workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?;

        let Some(existing) = existing else {
            return Err(laravel::Error::msg("Category mapping not found"));
        };

        #[derive(laravel::db::FromRow)]
        struct TargetAccountRow {
            account_type: String,
            is_active: bool,
        }

        let target: Option<TargetAccountRow> = db::query!(
            "SELECT account_type, is_active
             FROM accounts
             WHERE id = {account_id} AND workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?;

        let Some(target) = target else {
            return Err(laravel::Error::msg("Target account does not belong to this workspace"));
        };

        if !target.is_active {
            return Err(laravel::Error::msg("Cannot map category to an inactive account"));
        }

        if let Some(expected_type) = expected_account_type_for_mapping(&existing.mapping_type, &existing.source_key)
            && target.account_type != expected_type
        {
            return Err(laravel::Error::msg(format!(
                "Mapping '{}.{}' requires account_type '{}', got '{}'",
                existing.mapping_type, existing.source_key, expected_type, target.account_type
            )));
        }

        if let Some(tc_id) = tax_code_id {
            let exists: Option<i64> =
                db::query!("SELECT 1::BIGINT FROM tax_codes WHERE id = {tc_id} AND workspace_id = {workspace_id}")
                    .scalar()
                    .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg("Tax code does not belong to this workspace"));
            }
        }

        let updated: CategoryMapping = db::query!(
            "UPDATE category_mappings
             SET account_id = {account_id}, tax_code_id = {tax_code_id}, updated_at = now()
             WHERE id = {mapping_id} AND workspace_id = {workspace_id}
             RETURNING id, workspace_id, mapping_type, source_key, account_id, tax_code_id,
                       created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Category mapping not found"))?;

        CategoryMappingUpdated {
            workspace_id,
            mapping_id: updated.id,
            mapping_type: updated.mapping_type.clone(),
            source_key: updated.source_key.clone(),
            account_id: updated.account_id,
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(updated)
    }
}
