use laravel::db;
use laravel::str::Uuid;

use crate::models::Account;

pub struct CategoryResolver;

impl CategoryResolver {
    /// Resolves a posting account exclusively via explicit `category_mappings` and validates
    /// that the target account is active and matches one of `expected_account_types`.
    /// Fails loudly instead of falling back to an arbitrary account of the same type.
    pub async fn resolve(
        workspace_id: Uuid,
        mapping_type: &str,
        source_key: &str,
        expected_account_types: &[&str],
    ) -> laravel::Result<Account> {
        let account: Option<Account> = db::query!(
            "SELECT a.id, a.workspace_id, a.parent_id, a.account_number, a.name,
                    a.account_type, a.subtype, a.normal_balance, a.currency_code,
                    a.description, a.is_system, a.is_active, a.bir_income_category,
                    a.vat_classification, a.is_vat_exempt, a.default_atc_code,
                    a.created_at, a.updated_at
             FROM category_mappings cm
             INNER JOIN accounts a ON a.id = cm.account_id
             WHERE cm.workspace_id = {workspace_id}
               AND cm.mapping_type = {mapping_type}
               AND cm.source_key = {source_key}"
        )
        .select_one_as()
        .await?;

        let Some(account) = account else {
            return Err(laravel::Error::msg(format!(
                "Unresolved category mapping {mapping_type}:{source_key} in workspace {workspace_id}"
            )));
        };

        if !account.is_active {
            return Err(laravel::Error::msg(format!(
                "Category mapping {mapping_type}:{source_key} points to inactive account {} ({})",
                account.account_number, account.name
            )));
        }

        if !expected_account_types.is_empty() && !expected_account_types.contains(&account.account_type.as_str()) {
            return Err(laravel::Error::msg(format!(
                "Category mapping {mapping_type}:{source_key} resolved to incompatible account type '{}' (expected one of: {})",
                account.account_type,
                expected_account_types.join(", ")
            )));
        }

        Ok(account)
    }

    pub async fn resolve_fx_gain(workspace_id: Uuid) -> laravel::Result<Account> {
        Self::resolve(workspace_id, "fx", "fx_gain", &["other_income", "revenue"]).await
    }

    pub async fn resolve_fx_loss(workspace_id: Uuid) -> laravel::Result<Account> {
        Self::resolve(workspace_id, "fx", "fx_loss", &["other_expense", "expense"]).await
    }
}
