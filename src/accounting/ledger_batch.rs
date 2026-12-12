use std::collections::{HashMap, HashSet};

use laravel::db::{self, FromRow};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::accounting::journal::assert_operational_ledger_write_allowed;
use crate::accounting::{
    AmendJournalInput, CreateJournalInput, JournalLineInput, JournalService, JournalWithLines, LedgerQueryFilter,
    LedgerReadContext, LedgerReadService, LedgerRowItem, PeriodCloseService, PostedLineMetadataUpdate, TransactionKind,
    UpdateDraftInput, UpdatePostedMetadataInput,
};
use crate::models::{Account, WorkspaceRole};

fn deserialize_optional_nullable_uuid<'de, D>(deserializer: D) -> Result<Option<Option<Uuid>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Uuid>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BatchJournalUpdates {
    #[serde(default, deserialize_with = "deserialize_optional_nullable_uuid")]
    pub party_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub account_id: Option<Uuid>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable_uuid")]
    pub department_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable_uuid")]
    pub location_id: Option<Option<Uuid>>,
}

impl BatchJournalUpdates {
    pub fn is_empty(&self) -> bool {
        self.party_id.is_none()
            && self.account_id.is_none()
            && self.department_id.is_none()
            && self.location_id.is_none()
    }

    pub fn has_financial_or_party_change(&self) -> bool {
        self.party_id.is_some() || self.account_id.is_some()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchItemError {
    pub id: Uuid,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchUpdateResult {
    pub updated_count: usize,
    pub skipped_ids: Vec<Uuid>,
    pub errors: Vec<BatchItemError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchDeleteResult {
    pub deleted_count: usize,
    pub skipped_ids: Vec<Uuid>,
    pub errors: Vec<BatchItemError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateMatchPreview {
    pub can_merge: bool,
    pub warnings: Vec<String>,
    pub canonical: LedgerRowItem,
    pub duplicate: LedgerRowItem,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateMatchResult {
    pub merged: bool,
    pub canonical_id: Uuid,
    pub duplicate_id: Uuid,
}

#[derive(Debug, Clone, FromRow)]
struct LineLocationRow {
    id: Uuid,
    location_dimension_id: Option<Uuid>,
}

pub struct BatchUpdateRequest {
    pub workspace_id: Uuid,
    pub functional_currency: String,
    pub actor_user_id: i64,
    pub role: WorkspaceRole,
    pub ids: Vec<Uuid>,
    pub updates: BatchJournalUpdates,
    pub line_account_id: Option<Uuid>,
    pub reason: Option<String>,
}

pub struct LedgerBatchService;

impl LedgerBatchService {
    pub async fn batch_update(req: BatchUpdateRequest) -> laravel::Result<BatchUpdateResult> {
        if !req.role.can_draft_journals() {
            return Err(laravel::Error::msg("You do not have permission to edit transactions"));
        }
        if req.ids.is_empty() {
            return Ok(BatchUpdateResult {
                updated_count: 0,
                skipped_ids: Vec::new(),
                errors: Vec::new(),
            });
        }
        if req.updates.is_empty() {
            return Err(laravel::Error::msg(
                "At least one update field (party_id, account_id, department_id, location_id) is required",
            ));
        }

        let ws_id = req.workspace_id;
        assert_operational_ledger_write_allowed(ws_id).await?;
        Self::validate_update_references(ws_id, &req.updates).await?;

        let accounts: Vec<Account> = crate::accounting::AccountService::list(ws_id).await?;
        let accounts_by_id: HashMap<Uuid, &Account> = accounts.iter().map(|a| (a.id, a)).collect();

        let mut seen = HashSet::new();
        let mut updated_count = 0usize;
        let mut skipped_ids = Vec::new();
        let mut errors = Vec::new();

        for &journal_id in &req.ids {
            if !seen.insert(journal_id) {
                continue;
            }
            db::query!("SAVEPOINT ledger_batch_item").statement().await?;
            match Self::apply_single_update(&req, journal_id, &accounts_by_id).await {
                Ok(()) => {
                    db::query!("RELEASE SAVEPOINT ledger_batch_item").statement().await?;
                    updated_count += 1;
                }
                Err(err) => {
                    let _ = db::query!("ROLLBACK TO SAVEPOINT ledger_batch_item").statement().await;
                    let _ = db::query!("RELEASE SAVEPOINT ledger_batch_item").statement().await;
                    skipped_ids.push(journal_id);
                    errors.push(BatchItemError {
                        id: journal_id,
                        message: err.to_string(),
                    });
                }
            }
        }

        Ok(BatchUpdateResult {
            updated_count,
            skipped_ids,
            errors,
        })
    }

    async fn validate_update_references(ws_id: Uuid, updates: &BatchJournalUpdates) -> laravel::Result<()> {
        if let Some(Some(party_id)) = updates.party_id {
            let exists: Option<i64> = db::query!(
                "SELECT 1::BIGINT FROM parties WHERE workspace_id = {ws_id} AND id = {party_id} AND is_active = TRUE"
            )
            .scalar()
            .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg("Selected party does not exist in this workspace"));
            }
        }
        if let Some(account_id) = updates.account_id {
            let exists: Option<i64> = db::query!(
                "SELECT 1::BIGINT FROM accounts WHERE workspace_id = {ws_id} AND id = {account_id} AND is_active = TRUE"
            )
            .scalar()
            .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "Selected account does not exist or is inactive in this workspace",
                ));
            }
        }
        if let Some(Some(dept_id)) = updates.department_id {
            let exists: Option<i64> = db::query!(
                "SELECT 1::BIGINT FROM dimensions
                 WHERE workspace_id = {ws_id} AND id = {dept_id} AND dimension_type = 'department' AND is_active = TRUE"
            )
            .scalar()
            .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "Selected department does not exist in this workspace",
                ));
            }
        }
        if let Some(Some(loc_id)) = updates.location_id {
            let exists: Option<i64> = db::query!(
                "SELECT 1::BIGINT FROM dimensions
                 WHERE workspace_id = {ws_id} AND id = {loc_id} AND dimension_type = 'location' AND is_active = TRUE"
            )
            .scalar()
            .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "Selected location does not exist in this workspace",
                ));
            }
        }
        Ok(())
    }

    async fn load_location_dimension_ids(ws_id: Uuid) -> laravel::Result<HashSet<Uuid>> {
        #[derive(FromRow)]
        struct IdRow {
            id: Uuid,
        }
        let rows: Vec<IdRow> =
            db::query!("SELECT id FROM dimensions WHERE workspace_id = {ws_id} AND dimension_type = 'location'")
                .select_as()
                .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    async fn load_line_locations(ws_id: Uuid, journal_id: Uuid) -> laravel::Result<HashMap<Uuid, Option<Uuid>>> {
        let rows: Vec<LineLocationRow> = db::query!(
            "SELECT id, location_dimension_id
             FROM journal_lines
             WHERE workspace_id = {ws_id} AND journal_header_id = {journal_id}"
        )
        .select_as()
        .await?;
        Ok(rows.into_iter().map(|r| (r.id, r.location_dimension_id)).collect())
    }

    fn resolve_reclassification_target(
        jwl: &JournalWithLines,
        line_account_id: Option<Uuid>,
        accounts_by_id: &HashMap<Uuid, &Account>,
    ) -> laravel::Result<Vec<Uuid>> {
        if let Some(anchor_acct) = line_account_id {
            let counter_lines: Vec<&crate::models::JournalLine> =
                jwl.lines.iter().filter(|l| l.account_id != anchor_acct).collect();
            let distinct_counter_accts: HashSet<Uuid> = counter_lines.iter().map(|l| l.account_id).collect();
            if distinct_counter_accts.len() == 1 {
                return Ok(counter_lines.into_iter().map(|l| l.id).collect());
            }
            if distinct_counter_accts.len() > 1 {
                return Err(laravel::Error::msg(
                    "Cannot reclassify a split journal in batch edit; open the journal to edit lines",
                ));
            }
            return Ok(jwl.lines.iter().map(|l| l.id).collect());
        }

        if jwl.lines.len() == 2 {
            let is_cash_like = |acct_id: Uuid| {
                accounts_by_id
                    .get(&acct_id)
                    .and_then(|a| a.subtype.as_deref())
                    .is_some_and(|s| matches!(s, "cash" | "bank" | "credit_card"))
            };
            let l0_cash = is_cash_like(jwl.lines[0].account_id);
            let l1_cash = is_cash_like(jwl.lines[1].account_id);
            if l0_cash && !l1_cash {
                return Ok(vec![jwl.lines[1].id]);
            }
            if l1_cash && !l0_cash {
                return Ok(vec![jwl.lines[0].id]);
            }
            return Ok(vec![jwl.lines[1].id]);
        }

        Err(laravel::Error::msg(
            "Specify line_account_id to reclassify a multi-line journal in batch edit",
        ))
    }

    async fn apply_single_update(
        req: &BatchUpdateRequest,
        journal_id: Uuid,
        accounts_by_id: &HashMap<Uuid, &Account>,
    ) -> laravel::Result<()> {
        let ws_id = req.workspace_id;
        assert_operational_ledger_write_allowed(ws_id).await?;
        let jwl = JournalService::get_journal(ws_id, journal_id).await?;
        let header = &jwl.header;

        if header.status == "void" {
            return Err(laravel::Error::msg("Voided journals cannot be edited"));
        }
        if header.reversed_by_journal_id.is_some() {
            return Err(laravel::Error::msg(
                "Already reversed/amended journals cannot be edited",
            ));
        }

        PeriodCloseService::assert_date_open(ws_id, header.entry_date).await?;

        let target_line_ids: HashSet<Uuid> = if req.updates.account_id.is_some() {
            Self::resolve_reclassification_target(&jwl, req.line_account_id, accounts_by_id)?
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };

        let existing_locs = Self::load_line_locations(ws_id, journal_id).await?;
        let location_dim_ids = Self::load_location_dimension_ids(ws_id).await?;
        let kind: TransactionKind = header.transaction_type.parse().map_err(laravel::Error::msg)?;
        let line_matches_dim_scope = |line: &crate::models::JournalLine| -> bool {
            if kind.cascades_analytical_tags() {
                true
            } else if let Some(anchor_acct) = req.line_account_id {
                line.account_id == anchor_acct
            } else {
                true
            }
        };

        if header.status == "draft" {
            let new_party = match req.updates.party_id {
                Some(p) => p,
                None => header.party_id,
            };
            let is_foreign = !header.currency_code.eq_ignore_ascii_case(&req.functional_currency);
            let exchange_rate = jwl.lines.first().map(|l| l.exchange_rate.clone());
            let mut new_lines = Vec::with_capacity(jwl.lines.len());
            let mut desired_locs = Vec::with_capacity(jwl.lines.len());

            for line in &jwl.lines {
                let acct_id = if target_line_ids.contains(&line.id) {
                    req.updates.account_id.unwrap_or(line.account_id)
                } else {
                    line.account_id
                };
                let in_dim_scope = line_matches_dim_scope(line);
                let legacy_loc_in_dim = line.dimension_id.filter(|d| location_dim_ids.contains(d));
                let cur_loc = existing_locs.get(&line.id).copied().flatten();
                let (dim_id, loc_id) = if in_dim_scope {
                    let next_dim = match req.updates.department_id {
                        Some(d) => d,
                        None => {
                            if req.updates.location_id == Some(None) && legacy_loc_in_dim.is_some() {
                                None
                            } else {
                                line.dimension_id
                            }
                        }
                    };
                    let next_loc = match req.updates.location_id {
                        Some(l) => l,
                        None => {
                            if req.updates.department_id.is_some() && cur_loc.is_none() && legacy_loc_in_dim.is_some() {
                                legacy_loc_in_dim
                            } else {
                                cur_loc
                            }
                        }
                    };
                    (next_dim, next_loc)
                } else {
                    (line.dimension_id, cur_loc)
                };
                let line_party = match req.updates.party_id {
                    Some(p) => p,
                    None => line.party_id,
                };
                let (debit, credit) = if is_foreign {
                    (line.foreign_debit.clone(), line.foreign_credit.clone())
                } else {
                    (line.debit.clone(), line.credit.clone())
                };
                new_lines.push(JournalLineInput {
                    account_id: acct_id,
                    description: line.description.clone(),
                    debit,
                    credit,
                    party_id: line_party,
                    tax_code_id: line.tax_code_id,
                    dimension_id: dim_id,
                });
                desired_locs.push(loc_id);
            }

            let updated = JournalService::update_draft(
                ws_id,
                &req.functional_currency,
                req.actor_user_id,
                journal_id,
                UpdateDraftInput {
                    entry_date: header.entry_date,
                    description: header.description.clone(),
                    reference: header.reference.clone(),
                    currency_code: header.currency_code.clone(),
                    exchange_rate: if is_foreign { exchange_rate } else { None },
                    party_id: new_party,
                    lines: new_lines,
                },
            )
            .await?;

            for (line, loc_id) in updated.lines.iter().zip(desired_locs) {
                let lid = line.id;
                db::query!(
                    "UPDATE journal_lines SET location_dimension_id = {loc_id}, updated_at = now()
                     WHERE id = {lid} AND workspace_id = {ws_id}"
                )
                .update()
                .await?;
            }
            return Ok(());
        }

        // Posted journal path:
        // Requires posting permission (matching single-journal PUT /transactions/{id}).
        // - Dimension-only edits use existing `JournalService::update_posted_metadata` (which enforces
        //   `PeriodCloseService::assert_date_open`, workspace dimension ownership, and writes an audit log).
        // - `party_id` or `account_id` edits MUST go through `JournalService::amend_journal` (reversal + replacement).
        if !req.role.can_post_journals() {
            return Err(laravel::Error::msg(
                "Posting permission is required to edit or amend posted journals",
            ));
        }

        if !req.updates.has_financial_or_party_change() {
            let line_updates: Vec<PostedLineMetadataUpdate> = jwl
                .lines
                .iter()
                .filter(|line| line_matches_dim_scope(line))
                .map(|line| {
                    let legacy_loc_in_dim = line.dimension_id.filter(|d| location_dim_ids.contains(d));
                    let cur_loc = existing_locs.get(&line.id).copied().flatten();
                    let next_dim = match req.updates.department_id {
                        Some(d) => Some(d),
                        None if req.updates.location_id == Some(None) && legacy_loc_in_dim.is_some() => Some(None),
                        None => None,
                    };
                    let next_loc = match req.updates.location_id {
                        Some(l) => Some(l),
                        None if req.updates.department_id.is_some()
                            && cur_loc.is_none()
                            && legacy_loc_in_dim.is_some() =>
                        {
                            Some(legacy_loc_in_dim)
                        }
                        None => None,
                    };
                    PostedLineMetadataUpdate {
                        line_id: line.id,
                        description: None,
                        dimension_id: next_dim,
                        location_dimension_id: next_loc,
                    }
                })
                .collect();

            if !line_updates.is_empty() {
                JournalService::update_posted_metadata(
                    ws_id,
                    req.actor_user_id,
                    journal_id,
                    UpdatePostedMetadataInput {
                        reference: None,
                        line_updates,
                    },
                )
                .await?;
            }
            return Ok(());
        }

        let new_party = match req.updates.party_id {
            Some(p) => p,
            None => header.party_id,
        };
        let is_foreign = !header.currency_code.eq_ignore_ascii_case(&req.functional_currency);
        let exchange_rate = jwl.lines.first().map(|l| l.exchange_rate.clone());
        let mut replacement_lines = Vec::with_capacity(jwl.lines.len());
        let mut desired_locs = Vec::with_capacity(jwl.lines.len());

        for line in &jwl.lines {
            let acct_id = if target_line_ids.contains(&line.id) {
                req.updates.account_id.unwrap_or(line.account_id)
            } else {
                line.account_id
            };
            let in_dim_scope = line_matches_dim_scope(line);
            let legacy_loc_in_dim = line.dimension_id.filter(|d| location_dim_ids.contains(d));
            let cur_loc = existing_locs.get(&line.id).copied().flatten();
            let (dim_id, loc_id) = if in_dim_scope {
                let next_dim = match req.updates.department_id {
                    Some(d) => d,
                    None if req.updates.location_id == Some(None) && legacy_loc_in_dim.is_some() => None,
                    None => line.dimension_id,
                };
                let next_loc = match req.updates.location_id {
                    Some(l) => l,
                    None if req.updates.department_id.is_some() && cur_loc.is_none() && legacy_loc_in_dim.is_some() => {
                        legacy_loc_in_dim
                    }
                    None => cur_loc,
                };
                (next_dim, next_loc)
            } else {
                (line.dimension_id, cur_loc)
            };
            let line_party = match req.updates.party_id {
                Some(p) => p,
                None => line.party_id,
            };
            let (debit, credit) = if is_foreign {
                (line.foreign_debit.clone(), line.foreign_credit.clone())
            } else {
                (line.debit.clone(), line.credit.clone())
            };
            replacement_lines.push(JournalLineInput {
                account_id: acct_id,
                description: line.description.clone(),
                debit,
                credit,
                party_id: line_party,
                tax_code_id: line.tax_code_id,
                dimension_id: dim_id,
            });
            desired_locs.push(loc_id);
        }

        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Batch ledger reclassification")
            .to_string();

        let amended = JournalService::amend_journal(
            ws_id,
            &req.functional_currency,
            req.actor_user_id,
            journal_id,
            AmendJournalInput {
                amendment_date: header.entry_date,
                reason,
                replacement: Some(CreateJournalInput {
                    entry_date: header.entry_date,
                    transaction_type: kind,
                    description: header.description.clone(),
                    reference: header.reference.clone(),
                    currency_code: header.currency_code.clone(),
                    exchange_rate: if is_foreign { exchange_rate } else { None },
                    party_id: new_party,
                    idempotency_key: None,
                    lines: replacement_lines,
                }),
            },
        )
        .await?;

        if let Some(replacement) = amended.replacement {
            for (line, loc_id) in replacement.lines.iter().zip(desired_locs) {
                if loc_id.is_some() {
                    let lid = line.id;
                    db::query!(
                        "UPDATE journal_lines SET location_dimension_id = {loc_id}, updated_at = now()
                         WHERE id = {lid} AND workspace_id = {ws_id}"
                    )
                    .update()
                    .await?;
                }
            }
        }

        Ok(())
    }

    pub async fn batch_delete(
        workspace_id: Uuid,
        actor_user_id: i64,
        role: WorkspaceRole,
        ids: Vec<Uuid>,
    ) -> laravel::Result<BatchDeleteResult> {
        if !role.can_draft_journals() {
            return Err(laravel::Error::msg("You do not have permission to delete transactions"));
        }
        assert_operational_ledger_write_allowed(workspace_id).await?;
        let mut seen = HashSet::new();
        let mut deleted_count = 0usize;
        let mut skipped_ids = Vec::new();
        let mut errors = Vec::new();

        for journal_id in ids {
            if !seen.insert(journal_id) {
                continue;
            }
            match JournalService::delete_draft(workspace_id, actor_user_id, journal_id).await {
                Ok(()) => deleted_count += 1,
                Err(err) => {
                    skipped_ids.push(journal_id);
                    errors.push(BatchItemError {
                        id: journal_id,
                        message: err.to_string(),
                    });
                }
            }
        }

        Ok(BatchDeleteResult {
            deleted_count,
            skipped_ids,
            errors,
        })
    }

    async fn has_reconciliation_match(ws_id: Uuid, journal_id: Uuid) -> laravel::Result<bool> {
        let matched: Option<i64> = db::query!(
            "SELECT 1::BIGINT
             FROM reconciliation_matches rm
             JOIN journal_lines jl ON jl.id = rm.journal_line_id
             WHERE rm.workspace_id = {ws_id}
               AND jl.workspace_id = {ws_id}
               AND jl.journal_header_id = {journal_id}
             LIMIT 1"
        )
        .scalar()
        .await?;
        Ok(matched.is_some())
    }

    async fn load_single_ledger_row(
        ctx: &LedgerReadContext<'_>,
        jwl: &JournalWithLines,
    ) -> laravel::Result<LedgerRowItem> {
        let filter = LedgerQueryFilter {
            date_from: Some(jwl.header.entry_date),
            date_to: Some(jwl.header.entry_date),
            ..Default::default()
        };
        let read = LedgerReadService::query(ctx, &filter).await?;
        for group in read.groups {
            if let Some(row) = group.transactions.into_iter().find(|r| r.id == jwl.header.id) {
                return Ok(row);
            }
        }
        let total_debit = jwl.lines.iter().fold(Decimal::from(0), |acc, l| acc + l.debit.clone());
        let total_credit = jwl.lines.iter().fold(Decimal::from(0), |acc, l| acc + l.credit.clone());
        Ok(LedgerRowItem {
            id: jwl.header.id,
            line_id: jwl.lines.first().map(|l| l.id),
            entry_number: jwl.header.entry_number.clone(),
            reference: jwl.header.reference.clone(),
            entry_date: jwl.header.entry_date.to_string(),
            transaction_type: jwl.header.transaction_type.clone(),
            description: jwl.header.description.clone(),
            status: jwl.header.status.clone(),
            source: "manual".to_string(),
            is_matched: false,
            line_count: jwl.lines.len(),
            party_id: jwl.header.party_id,
            party_name: None,
            category_account_id: None,
            category_name: None,
            department_id: None,
            department_name: None,
            location_id: None,
            location_name: None,
            created_by_name: None,
            created_by_initials: None,
            debit: format!("{:.2}", total_debit),
            credit: format!("{:.2}", total_credit),
            foreign_debit: None,
            foreign_credit: None,
            running_balance: None,
            currency_code: jwl.header.currency_code.clone(),
            functional_total_debit: Some(format!("{:.2}", total_debit)),
        })
    }

    pub async fn match_preview(
        ctx: &LedgerReadContext<'_>,
        canonical_id: Uuid,
        duplicate_id: Uuid,
    ) -> laravel::Result<DuplicateMatchPreview> {
        let ws_id = ctx.workspace_id;
        let canonical_jwl = JournalService::get_journal(ws_id, canonical_id).await?;
        let duplicate_jwl = JournalService::get_journal(ws_id, duplicate_id).await?;

        let mut can_merge = true;
        let mut warnings = Vec::new();

        if canonical_id == duplicate_id {
            can_merge = false;
            warnings.push("Cannot match a journal with itself".to_string());
        }
        if canonical_jwl.header.status == "void" || canonical_jwl.header.reversed_by_journal_id.is_some() {
            can_merge = false;
            warnings.push("Canonical journal is voided or already reversed".to_string());
        }
        if duplicate_jwl.header.status == "void" || duplicate_jwl.header.reversed_by_journal_id.is_some() {
            can_merge = false;
            warnings.push("Duplicate journal is already voided or reversed".to_string());
        }
        if duplicate_jwl.header.reverses_journal_id.is_some() {
            can_merge = false;
            warnings.push("Cannot supersede a reversal journal".to_string());
        }
        if canonical_jwl.header.status == "draft" && duplicate_jwl.header.status == "posted" {
            can_merge = false;
            warnings.push(
                "Cannot keep a draft as canonical while superseding a posted journal; pick the posted entry as canonical or post the draft first".to_string(),
            );
        }
        if PeriodCloseService::assert_date_open(ws_id, duplicate_jwl.header.entry_date)
            .await
            .is_err()
        {
            can_merge = false;
            warnings.push("Duplicate journal is in a closed accounting period".to_string());
        }
        if Self::has_reconciliation_match(ws_id, duplicate_id).await? {
            can_merge = false;
            warnings.push("Duplicate journal is linked to a bank reconciliation; unmatch it first".to_string());
        }

        // Advisory warnings (still mergeable)
        if !canonical_jwl
            .header
            .currency_code
            .eq_ignore_ascii_case(&duplicate_jwl.header.currency_code)
        {
            warnings.push(format!(
                "Currencies differ ({} vs {})",
                canonical_jwl.header.currency_code, duplicate_jwl.header.currency_code
            ));
        }
        let canon_total = canonical_jwl
            .lines
            .iter()
            .fold(Decimal::from(0), |acc, l| acc + l.debit.clone());
        let dup_total = duplicate_jwl
            .lines
            .iter()
            .fold(Decimal::from(0), |acc, l| acc + l.debit.clone());
        if canon_total != dup_total {
            warnings.push(format!("Amounts differ ({:.2} vs {:.2})", canon_total, dup_total));
        }
        if canonical_jwl.header.party_id != duplicate_jwl.header.party_id {
            warnings.push("Parties differ between the two entries".to_string());
        }

        let canonical = Self::load_single_ledger_row(ctx, &canonical_jwl).await?;
        let duplicate = Self::load_single_ledger_row(ctx, &duplicate_jwl).await?;

        Ok(DuplicateMatchPreview {
            can_merge,
            warnings,
            canonical,
            duplicate,
        })
    }

    pub async fn match_confirm(
        workspace_id: Uuid,
        actor_user_id: i64,
        role: WorkspaceRole,
        canonical_id: Uuid,
        duplicate_id: Uuid,
        reason: &str,
        idempotency_key: &str,
    ) -> laravel::Result<DuplicateMatchResult> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        let trimmed_reason = reason.trim();
        if trimmed_reason.is_empty() {
            return Err(laravel::Error::msg("A reason is required to match duplicate journals"));
        }
        let trimmed_key = idempotency_key.trim();
        if trimmed_key.is_empty() {
            return Err(laravel::Error::msg("idempotency_key is required"));
        }

        // Idempotency check in activity_logs (must match the original canonical/duplicate pair)
        let existing_meta: Option<serde_json::Value> = db::query!(
            "SELECT metadata
             FROM activity_logs
             WHERE workspace_id = {workspace_id}
               AND action = 'journal.duplicate_matched'
               AND metadata->>'idempotency_key' = {trimmed_key}
             LIMIT 1"
        )
        .scalar()
        .await?;
        if let Some(meta) = existing_meta {
            let stored_canon = meta.get("canonical_id").and_then(|v| v.as_str());
            let stored_dup = meta.get("duplicate_id").and_then(|v| v.as_str());
            if stored_canon == Some(&canonical_id.to_string()) && stored_dup == Some(&duplicate_id.to_string()) {
                return Ok(DuplicateMatchResult {
                    merged: true,
                    canonical_id,
                    duplicate_id,
                });
            }
            return Err(laravel::Error::msg(
                "Idempotency key was already used for a different journal pair",
            ));
        }

        if canonical_id == duplicate_id {
            return Err(laravel::Error::msg("Cannot match a journal with itself"));
        }

        let canonical = JournalService::get_journal(workspace_id, canonical_id).await?;
        let duplicate = JournalService::get_journal(workspace_id, duplicate_id).await?;

        if canonical.header.status == "void" || canonical.header.reversed_by_journal_id.is_some() {
            return Err(laravel::Error::msg("Canonical journal is voided or already reversed"));
        }
        if duplicate.header.status == "void" || duplicate.header.reversed_by_journal_id.is_some() {
            return Err(laravel::Error::msg("Duplicate journal is already voided or reversed"));
        }
        if duplicate.header.reverses_journal_id.is_some() {
            return Err(laravel::Error::msg("Cannot supersede a reversal journal"));
        }
        if canonical.header.status == "draft" && duplicate.header.status == "posted" {
            return Err(laravel::Error::msg(
                "Cannot keep a draft as canonical while superseding a posted journal; pick the posted entry as canonical or post the draft first",
            ));
        }

        PeriodCloseService::assert_date_open(workspace_id, duplicate.header.entry_date).await?;
        if Self::has_reconciliation_match(workspace_id, duplicate_id).await? {
            return Err(laravel::Error::msg(
                "Duplicate journal is linked to a bank reconciliation; unmatch it first",
            ));
        }

        if duplicate.header.status == "posted" {
            if !role.can_void_or_reverse_journals() {
                return Err(laravel::Error::msg(
                    "Void/reverse permission is required to supersede a posted duplicate journal",
                ));
            }
            JournalService::void_journal(workspace_id, actor_user_id, duplicate_id).await?;
        } else {
            if !role.can_draft_journals() {
                return Err(laravel::Error::msg(
                    "Draft permission is required to supersede a draft duplicate journal",
                ));
            }
            // Mark draft as void without deleting it so audit trail links canonical <-> duplicate
            db::query!(
                "UPDATE journal_headers
                 SET status = 'void', voided_at = now(), voided_by = {actor_user_id}, updated_at = now()
                 WHERE id = {duplicate_id} AND workspace_id = {workspace_id} AND status = 'draft'"
            )
            .update()
            .await?;
        }

        let log_id = laravel::str::uuid();
        let meta = json!({
            "canonical_id": canonical_id,
            "duplicate_id": duplicate_id,
            "reason": trimmed_reason,
            "idempotency_key": trimmed_key,
        });
        db::query!(
            "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
             VALUES ({log_id}, {workspace_id}, {actor_user_id}, 'journal.duplicate_matched', 'journal_header', {duplicate_id}, {meta})"
        )
        .insert()
        .await?;

        Ok(DuplicateMatchResult {
            merged: true,
            canonical_id,
            duplicate_id,
        })
    }
}
