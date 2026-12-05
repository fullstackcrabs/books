use std::collections::HashSet;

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
        let account_number = input.account_number.trim().to_string();
        let name = input.name.trim().to_string();
        if account_number.is_empty() || name.is_empty() {
            return Err(laravel::Error::msg("Account number and name are required"));
        }

        if let Some(parent_id) = input.parent_id {
            Self::validate_parent(workspace_id, None, parent_id, &input.account_type).await?;
        }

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
