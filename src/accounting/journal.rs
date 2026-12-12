use std::collections::HashSet;
use std::str::FromStr;

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounting::exchange_rate::ExchangeRateService;
use crate::accounting::money::{MONEY_SCALE, normalize_currency};
use crate::accounting::period_close::PeriodCloseService;
use crate::accounting::sequences::NumberSequenceService;
use crate::migration::write_authority::MigrationJournalWriteAuthority;
use crate::models::{JournalHeader, JournalLine};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionKind {
    PayIn,
    PayOut,
    Transfer,
    Journal,
}

impl TransactionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PayIn => "pay_in",
            Self::PayOut => "pay_out",
            Self::Transfer => "transfer",
            Self::Journal => "journal",
        }
    }

    pub fn sequence_key_and_prefix(self) -> (&'static str, &'static str) {
        match self {
            Self::PayIn => ("pay_in", "PI-"),
            Self::PayOut => ("pay_out", "PO-"),
            Self::Transfer => ("transfer", "TR-"),
            Self::Journal => ("journal", "JE-"),
        }
    }

    pub fn cascades_analytical_tags(self) -> bool {
        matches!(self, Self::PayIn | Self::PayOut | Self::Transfer)
    }
}

impl FromStr for TransactionKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pay_in" => Ok(Self::PayIn),
            "pay_out" => Ok(Self::PayOut),
            "transfer" => Ok(Self::Transfer),
            "journal" => Ok(Self::Journal),
            other => Err(format!("invalid transaction_type: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalLineInput {
    pub account_id: Uuid,
    pub description: Option<String>,
    pub debit: Decimal,
    pub credit: Decimal,
    pub party_id: Option<Uuid>,
    pub tax_code_id: Option<Uuid>,
    pub dimension_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateJournalInput {
    pub entry_date: Date,
    pub transaction_type: TransactionKind,
    pub description: String,
    pub reference: Option<String>,
    pub currency_code: String,
    pub exchange_rate: Option<Decimal>,
    pub party_id: Option<Uuid>,
    pub idempotency_key: Option<String>,
    pub lines: Vec<JournalLineInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateDraftInput {
    pub entry_date: Date,
    pub description: String,
    pub reference: Option<String>,
    pub currency_code: String,
    pub exchange_rate: Option<Decimal>,
    pub party_id: Option<Uuid>,
    pub lines: Vec<JournalLineInput>,
}

fn deserialize_optional_nullable_uuid<'de, D>(deserializer: D) -> Result<Option<Option<Uuid>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Uuid>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostedLineMetadataUpdate {
    pub line_id: Uuid,
    #[serde(default)]
    pub description: Option<String>,
    /// `None` = omitted (preserve existing), `Some(None)` = explicit `null` (clear), `Some(Some(id))` = set.
    #[serde(default, deserialize_with = "deserialize_optional_nullable_uuid")]
    pub dimension_id: Option<Option<Uuid>>,
    /// `None` = omitted (preserve existing), `Some(None)` = explicit `null` (clear), `Some(Some(id))` = set.
    #[serde(default, deserialize_with = "deserialize_optional_nullable_uuid")]
    pub location_dimension_id: Option<Option<Uuid>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePostedMetadataInput {
    pub reference: Option<String>,
    pub line_updates: Vec<PostedLineMetadataUpdate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmendJournalInput {
    pub amendment_date: Date,
    pub reason: String,
    pub replacement: Option<CreateJournalInput>,
}

#[derive(Debug, Clone)]
pub(crate) struct MigrationJournalReversalMetadata {
    pub description: Option<String>,
    pub reference: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalWithLines {
    pub header: JournalHeader,
    pub lines: Vec<JournalLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AmendJournalResult {
    pub original_id: Uuid,
    pub reversal: JournalWithLines,
    pub replacement: Option<JournalWithLines>,
}

#[derive(Debug, Clone, Default)]
pub struct JournalListFilter {
    pub status: Option<String>,
    pub transaction_type: Option<String>,
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
}

#[derive(Debug, Clone)]
struct ResolvedLine {
    account_id: Uuid,
    description: Option<String>,
    debit: Decimal,
    credit: Decimal,
    currency_code: String,
    exchange_rate: Decimal,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
}

#[derive(laravel::db::FromRow)]
struct LineNumberLocationRow {
    line_number: i32,
    location_dimension_id: Option<Uuid>,
}

#[derive(laravel::db::FromRow)]
struct AccountCheckRow {
    id: Uuid,
    account_number: String,
    account_type: String,
    is_active: bool,
}

#[derive(Debug, Clone)]
pub struct SugarLine {
    pub account_id: Uuid,
    pub amount: Decimal,
    pub description: Option<String>,
    pub tax_code_id: Option<Uuid>,
    pub dimension_id: Option<Uuid>,
}

pub struct JournalService;

pub(crate) async fn assert_operational_ledger_write_allowed(workspace_id: Uuid) -> laravel::Result<()> {
    let state: Option<(String, Option<String>)> = db::query!(
        "SELECT migration_interaction_mode, parallel_run_write_policy
         FROM workspace_migration_states
         WHERE workspace_id = {workspace_id}
         FOR SHARE"
    )
    .select_one_as()
    .await?;
    let Some((mode, write_policy)) = state else {
        return Err(laravel::Error::msg("workspace migration state missing"));
    };
    let hard_read_only_shadow =
        mode == "quickbooks_authoritative_shadow" && write_policy.as_deref() == Some("hard_read_only");
    if matches!(mode.as_str(), "migration_trial" | "cutover_frozen") || hard_read_only_shadow {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "operational journal writes are hard-blocked while the workspace is a QuickBooks migration trial, hard-read-only shadow, or cutover freeze",
        ));
    }
    Ok(())
}

impl JournalService {
    /// Builds balanced lines for a `pay_in` (Debit bank/asset account, Credit revenue/category lines).
    pub fn build_pay_in_lines(
        deposit_account_id: Uuid,
        credits: Vec<SugarLine>,
        party_id: Option<Uuid>,
    ) -> laravel::Result<Vec<JournalLineInput>> {
        if credits.is_empty() {
            return Err(laravel::Error::msg("pay_in requires at least one credit line"));
        }
        let zero = Decimal::from(0_i64);
        let mut total = Decimal::from(0_i64);
        let mut lines = Vec::with_capacity(credits.len() + 1);

        for item in credits {
            if item.amount <= zero {
                return Err(laravel::Error::msg("pay_in line amounts must be positive"));
            }
            let rounded = item.amount.round(MONEY_SCALE);
            total = (&total + &rounded).round(MONEY_SCALE);
            lines.push(JournalLineInput {
                account_id: item.account_id,
                description: item.description,
                debit: zero.clone(),
                credit: rounded,
                party_id,
                tax_code_id: item.tax_code_id,
                dimension_id: item.dimension_id,
            });
        }

        lines.insert(
            0,
            JournalLineInput {
                account_id: deposit_account_id,
                description: Some("Deposit".to_string()),
                debit: total,
                credit: zero,
                party_id,
                tax_code_id: None,
                dimension_id: None,
            },
        );
        Ok(lines)
    }

    /// Builds balanced lines for a `pay_out` (Credit bank/asset/liability account, Debit expense/category lines).
    pub fn build_pay_out_lines(
        payment_account_id: Uuid,
        debits: Vec<SugarLine>,
        party_id: Option<Uuid>,
    ) -> laravel::Result<Vec<JournalLineInput>> {
        if debits.is_empty() {
            return Err(laravel::Error::msg("pay_out requires at least one debit line"));
        }
        let zero = Decimal::from(0_i64);
        let mut total = Decimal::from(0_i64);
        let mut lines = Vec::with_capacity(debits.len() + 1);

        for item in debits {
            if item.amount <= zero {
                return Err(laravel::Error::msg("pay_out line amounts must be positive"));
            }
            let rounded = item.amount.round(MONEY_SCALE);
            total = (&total + &rounded).round(MONEY_SCALE);
            lines.push(JournalLineInput {
                account_id: item.account_id,
                description: item.description,
                debit: rounded,
                credit: zero.clone(),
                party_id,
                tax_code_id: item.tax_code_id,
                dimension_id: item.dimension_id,
            });
        }

        lines.insert(
            0,
            JournalLineInput {
                account_id: payment_account_id,
                description: Some("Payment".to_string()),
                debit: zero,
                credit: total,
                party_id,
                tax_code_id: None,
                dimension_id: None,
            },
        );
        Ok(lines)
    }

    /// Builds a 2-line transfer (Credit `from_account_id`, Debit `to_account_id`).
    pub fn build_transfer_lines(
        from_account_id: Uuid,
        to_account_id: Uuid,
        amount: Decimal,
        description: Option<String>,
        dimension_id: Option<Uuid>,
    ) -> laravel::Result<Vec<JournalLineInput>> {
        if from_account_id == to_account_id {
            return Err(laravel::Error::msg(
                "Transfer source and destination accounts must differ",
            ));
        }
        let zero = Decimal::from(0_i64);
        if amount <= zero {
            return Err(laravel::Error::msg("Transfer amount must be positive"));
        }
        let rounded = amount.round(MONEY_SCALE);
        Ok(vec![
            JournalLineInput {
                account_id: from_account_id,
                description: description.clone(),
                debit: zero.clone(),
                credit: rounded.clone(),
                party_id: None,
                tax_code_id: None,
                dimension_id,
            },
            JournalLineInput {
                account_id: to_account_id,
                description,
                debit: rounded,
                credit: zero,
                party_id: None,
                tax_code_id: None,
                dimension_id,
            },
        ])
    }

    /// Looks up the exact durable replay for this create request without creating a journal.
    pub(crate) async fn lookup_exact_journal_replay(
        workspace_id: Uuid,
        input: &CreateJournalInput,
        post_immediately: bool,
    ) -> laravel::Result<Option<JournalWithLines>> {
        let req_hash = compute_request_hash(input, post_immediately)?;
        let Some(ref key) = input.idempotency_key else {
            return Ok(None);
        };
        Self::lookup_idempotent_journal(workspace_id, "journal.create", key, &req_hash).await
    }

    /// Creates a draft journal (or creates + posts atomically when `post_immediately = true`).
    /// Must be called inside `with_workspace_context`.
    pub async fn create_journal(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        input: CreateJournalInput,
        post_immediately: bool,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        Self::create_journal_with_source(
            workspace_id,
            functional_currency,
            actor_user_id,
            input,
            post_immediately,
            "manual",
        )
        .await
    }

    /// Creates a migration-import journal through the same validation and posting path while
    /// recording immutable source metadata at insert time.
    pub async fn create_import_journal(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        input: CreateJournalInput,
        post_immediately: bool,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        Self::create_journal_with_source(
            workspace_id,
            functional_currency,
            actor_user_id,
            input,
            post_immediately,
            "import",
        )
        .await
    }

    /// Creates migration-owned import journals without the operational-write block. The
    /// authority token can only be issued inside the migration module, so HTTP handlers and
    /// ordinary ingestion writers cannot reach this bypass.
    pub(crate) async fn create_migration_import_journal(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        input: CreateJournalInput,
        post_immediately: bool,
        _authority: &MigrationJournalWriteAuthority,
    ) -> laravel::Result<JournalWithLines> {
        Self::create_journal_with_source(
            workspace_id,
            functional_currency,
            actor_user_id,
            input,
            post_immediately,
            "import",
        )
        .await
    }

    async fn create_journal_with_source(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        input: CreateJournalInput,
        post_immediately: bool,
        source: &str,
    ) -> laravel::Result<JournalWithLines> {
        let req_hash = compute_request_hash(&input, post_immediately)?;
        if let Some(ref key) = input.idempotency_key
            && let Some(existing) =
                Self::lookup_idempotent_journal(workspace_id, "journal.create", key, &req_hash).await?
        {
            return Ok(existing);
        }

        PeriodCloseService::assert_date_open(workspace_id, input.entry_date).await?;
        Self::validate_workspace_references(workspace_id, input.party_id, &input.lines).await?;

        // Lock the workspace row FOR SHARE so a concurrent settings currency change
        // (which locks FOR UPDATE) cannot interleave with journal creation.
        let live_functional_currency: String =
            db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id} FOR SHARE")
                .scalar()
                .await?
                .unwrap_or_else(|| functional_currency.to_string());

        let resolved_lines = Self::validate_and_resolve_lines(
            workspace_id,
            &live_functional_currency,
            input.transaction_type,
            input.entry_date,
            &input.currency_code,
            input.exchange_rate.clone(),
            &input.lines,
            post_immediately,
        )
        .await?;

        let (seq_key, prefix) = input.transaction_type.sequence_key_and_prefix();
        let entry_number = NumberSequenceService::next_number(workspace_id, seq_key, prefix).await?;
        let currency = normalize_currency(&input.currency_code)?;
        let header_id = str::uuid();
        let tx_type = input.transaction_type.as_str().to_string();
        let description = input.description.trim().to_string();
        if description.is_empty() {
            return Err(laravel::Error::msg("Journal description cannot be empty"));
        }

        let entry_date = input.entry_date;
        let reference = input.reference;
        let party_id = input.party_id;
        let idem_key = input.idempotency_key.clone();
        let header: JournalHeader = db::query!(
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, reference, currency_code, party_id, idempotency_key, created_by, source
             )
             VALUES (
                 {header_id}, {workspace_id}, {entry_number}, {entry_date}, {tx_type}, 'draft',
                 {description}, {reference}, {currency}, {party_id}, {idem_key}, {actor_user_id}, {source}
             )
             RETURNING id, workspace_id, entry_number, entry_date, transaction_type, status,
                       description, reference, currency_code, party_id,
                       reverses_journal_id, reversed_by_journal_id,
                       replaces_journal_id, amendment_reason,
                       idempotency_key, posted_at, posted_by, voided_at, voided_by,
                       created_by, created_at, updated_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create journal header"))?;

        let lines = Self::insert_lines(workspace_id, header.id, &resolved_lines).await?;

        let final_header = if post_immediately {
            Self::transition_draft_to_posted(workspace_id, header.id, actor_user_id).await?
        } else {
            Self::log_activity(
                workspace_id,
                actor_user_id,
                "journal.drafted",
                header.id,
                json!({ "entry_number": header.entry_number }),
            )
            .await?;
            header
        };

        let result = JournalWithLines {
            header: final_header,
            lines,
        };

        if let Some(ref key) = input.idempotency_key {
            Self::record_idempotency(workspace_id, "journal.create", key, &req_hash, result.header.id).await?;
        }

        Ok(result)
    }

    pub async fn update_draft(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        journal_id: Uuid,
        input: UpdateDraftInput,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        let existing = Self::fetch_header_for_update(workspace_id, journal_id).await?;
        if existing.status != "draft" {
            return Err(laravel::Error::msg(
                "Only draft journals can be edited; use amend-by-reversal for posted entries",
            ));
        }

        PeriodCloseService::assert_date_change_open(workspace_id, existing.entry_date, input.entry_date).await?;
        Self::validate_workspace_references(workspace_id, input.party_id, &input.lines).await?;

        let kind: TransactionKind = existing.transaction_type.parse().map_err(laravel::Error::msg)?;
        let resolved_lines = Self::validate_and_resolve_lines(
            workspace_id,
            functional_currency,
            kind,
            input.entry_date,
            &input.currency_code,
            input.exchange_rate,
            &input.lines,
            false,
        )
        .await?;

        let currency = normalize_currency(&input.currency_code)?;
        let description = input.description.trim().to_string();
        if description.is_empty() {
            return Err(laravel::Error::msg("Journal description cannot be empty"));
        }

        let entry_date = input.entry_date;
        let reference = input.reference;
        let party_id = input.party_id;
        let updated: JournalHeader = db::query!(
            "UPDATE journal_headers
             SET entry_date = {entry_date},
                 description = {description},
                 reference = {reference},
                 currency_code = {currency},
                 party_id = {party_id},
                 updated_at = now()
             WHERE id = {journal_id} AND workspace_id = {workspace_id} AND status = 'draft'
             RETURNING id, workspace_id, entry_number, entry_date, transaction_type, status,
                       description, reference, currency_code, party_id,
                       reverses_journal_id, reversed_by_journal_id,
                       replaces_journal_id, amendment_reason,
                       idempotency_key, posted_at, posted_by, voided_at, voided_by,
                       created_by, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Draft journal not found"))?;

        let preserved_locs: Vec<LineNumberLocationRow> = db::query!(
            "SELECT line_number, location_dimension_id
             FROM journal_lines
             WHERE journal_header_id = {journal_id} AND workspace_id = {workspace_id}
               AND location_dimension_id IS NOT NULL"
        )
        .select_as()
        .await?;

        db::query!("DELETE FROM journal_lines WHERE journal_header_id = {journal_id}")
            .delete()
            .await?;

        let lines = Self::insert_lines(workspace_id, journal_id, &resolved_lines).await?;

        for row in preserved_locs {
            if let Some(loc_id) = row.location_dimension_id {
                let ln = row.line_number;
                db::query!(
                    "UPDATE journal_lines
                     SET location_dimension_id = {loc_id}, updated_at = now()
                     WHERE journal_header_id = {journal_id}
                       AND workspace_id = {workspace_id}
                       AND line_number = {ln}"
                )
                .update()
                .await?;
            }
        }

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.draft_updated",
            journal_id,
            json!({ "entry_number": updated.entry_number }),
        )
        .await?;

        Ok(JournalWithLines { header: updated, lines })
    }

    pub async fn delete_draft(workspace_id: Uuid, actor_user_id: i64, journal_id: Uuid) -> laravel::Result<()> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        let existing = Self::fetch_header_for_update(workspace_id, journal_id).await?;
        if existing.status != "draft" {
            return Err(laravel::Error::msg("Only draft journals can be deleted"));
        }

        PeriodCloseService::assert_date_open(workspace_id, existing.entry_date).await?;

        let reset_item_ids = crate::ingestion::IngestionService::reset_deleted_journal_commits(
            workspace_id,
            journal_id,
            crate::ingestion::IngestionActor::user(actor_user_id, laravel::str::uuid()),
        )
        .await?;

        db::query!(
            "DELETE FROM journal_headers
             WHERE id = {journal_id} AND workspace_id = {workspace_id} AND status = 'draft'"
        )
        .delete()
        .await?;

        // Deleting an editable draft intentionally retires its replay key. Replay metadata
        // is not audit history; posted journals cannot reach this path and remain durable.
        if let Some(ref key) = existing.idempotency_key {
            let operation = "journal.create";
            db::query!(
                "DELETE FROM operation_idempotency
                 WHERE workspace_id = {workspace_id}
                   AND operation = {operation}
                   AND idempotency_key = {key}"
            )
            .delete()
            .await?;
        }

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.draft_deleted",
            journal_id,
            json!({
                "entry_number": existing.entry_number,
                "reset_ingestion_item_ids": reset_item_ids,
            }),
        )
        .await?;

        Ok(())
    }

    pub async fn post_draft(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        Self::post_draft_inner(workspace_id, actor_user_id, journal_id).await
    }

    pub(crate) async fn post_migration_draft(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
        _authority: &MigrationJournalWriteAuthority,
    ) -> laravel::Result<JournalWithLines> {
        Self::post_draft_inner(workspace_id, actor_user_id, journal_id).await
    }

    async fn post_draft_inner(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
    ) -> laravel::Result<JournalWithLines> {
        let existing = Self::fetch_header_for_update(workspace_id, journal_id).await?;
        if existing.status != "draft" {
            return Err(laravel::Error::msg(format!(
                "Cannot post journal with status '{}'",
                existing.status
            )));
        }

        PeriodCloseService::assert_date_open(workspace_id, existing.entry_date).await?;

        let lines = Self::fetch_lines(journal_id).await?;
        Self::assert_lines_balanced(&lines)?;
        Self::assert_line_accounts_active(workspace_id, &lines).await?;

        let header = Self::transition_draft_to_posted(workspace_id, journal_id, actor_user_id).await?;

        #[derive(db::FromRow)]
        struct StagedCommitLinkRow {
            id: Uuid,
            commit_idempotency_key: Option<String>,
            commit_source: Option<String>,
        }
        let linked_rows: Vec<StagedCommitLinkRow> = db::query!(
            "SELECT id, commit_idempotency_key, commit_source
             FROM ingestion_items
             WHERE workspace_id = {workspace_id}
               AND committed_journal_id = {journal_id}
               AND commit_state = 'journal_draft_committed'
             ORDER BY id
             FOR UPDATE"
        )
        .select_as()
        .await?;
        for row in linked_rows {
            let source = match row.commit_source.as_deref() {
                Some("staged_bridge") => crate::ingestion::CommitSource::StagedBridge,
                Some("legacy_direct_import") => crate::ingestion::CommitSource::LegacyDirectImport,
                Some("legacy_smart_upload") => crate::ingestion::CommitSource::LegacySmartUpload,
                Some("connector") => crate::ingestion::CommitSource::Connector,
                _ => continue,
            };
            crate::ingestion::IngestionService::record_commit_transition(
                workspace_id,
                row.id,
                crate::ingestion::CommitState::JournalPostCommitted,
                crate::ingestion::CommitLinkage::Journal {
                    journal_id,
                    status: crate::ingestion::JournalCommitStatus::Posted,
                    entry_number: header.entry_number.clone(),
                    idempotency_key: row.commit_idempotency_key,
                    source,
                },
                crate::ingestion::IngestionActor::user(actor_user_id, laravel::str::uuid()),
                Some("existing journal posting linked back to staged row".to_string()),
            )
            .await?;
        }

        Ok(JournalWithLines { header, lines })
    }

    pub async fn void_journal(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        Self::void_journal_inner(workspace_id, actor_user_id, journal_id).await
    }

    pub(crate) async fn void_migration_journal(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
        _authority: &MigrationJournalWriteAuthority,
    ) -> laravel::Result<JournalWithLines> {
        Self::void_journal_inner(workspace_id, actor_user_id, journal_id).await
    }

    async fn void_journal_inner(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
    ) -> laravel::Result<JournalWithLines> {
        let existing = Self::fetch_header_for_update(workspace_id, journal_id).await?;
        if existing.status != "posted" {
            return Err(laravel::Error::msg(format!(
                "Only posted journals can be voided (current status: '{}')",
                existing.status
            )));
        }
        if existing.reverses_journal_id.is_some() {
            return Err(laravel::Error::msg(
                "Cannot void a reversal journal; post a replacement or new adjustment instead",
            ));
        }
        if existing.reversed_by_journal_id.is_some() {
            return Err(laravel::Error::msg(
                "Cannot void a journal that has already been reversed",
            ));
        }

        PeriodCloseService::assert_date_open(workspace_id, existing.entry_date).await?;
        Self::assert_not_in_finalized_reconciliation(journal_id).await?;

        let header: JournalHeader = db::query!(
            "UPDATE journal_headers
             SET status = 'void', voided_at = now(), voided_by = {actor_user_id}, updated_at = now()
             WHERE id = {journal_id} AND workspace_id = {workspace_id} AND status = 'posted'
             RETURNING id, workspace_id, entry_number, entry_date, transaction_type, status,
                       description, reference, currency_code, party_id,
                       reverses_journal_id, reversed_by_journal_id,
                       replaces_journal_id, amendment_reason,
                       idempotency_key, posted_at, posted_by, voided_at, voided_by,
                       created_by, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Posted journal not found"))?;

        let synced_item_ids = crate::ingestion::IngestionService::sync_voided_journal_commits(
            workspace_id,
            journal_id,
            &header.entry_number,
            crate::ingestion::IngestionActor::user(actor_user_id, laravel::str::uuid()),
        )
        .await?;

        let lines = Self::fetch_lines(journal_id).await?;

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.voided",
            journal_id,
            json!({
                "entry_number": header.entry_number,
                "synced_ingestion_item_ids": synced_item_ids,
            }),
        )
        .await?;

        crate::events::JournalVoided {
            workspace_id,
            journal_id: header.id,
            entry_number: header.entry_number.clone(),
            occurred_at: crate::events::now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(JournalWithLines { header, lines })
    }

    /// Inline non-financial edits on a posted journal (`reference` on header; `dimension_id` and
    /// `description` on lines). Cascades `dimension_id` across sibling lines for `pay_in`,
    /// `pay_out`, and `transfer`, while keeping `journal` lines isolated.
    pub async fn update_posted_metadata(
        workspace_id: Uuid,
        actor_user_id: i64,
        journal_id: Uuid,
        input: UpdatePostedMetadataInput,
    ) -> laravel::Result<JournalWithLines> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        let existing = Self::fetch_header_for_update(workspace_id, journal_id).await?;
        if existing.status != "posted" {
            return Err(laravel::Error::msg(
                "Metadata inline edit applies only to posted journals",
            ));
        }

        PeriodCloseService::assert_date_open(workspace_id, existing.entry_date).await?;

        let dim_ids: HashSet<Uuid> = input
            .line_updates
            .iter()
            .filter_map(|u| u.dimension_id.flatten())
            .collect();
        for dim_id in dim_ids {
            let exists: Option<i64> =
                db::query!("SELECT 1::BIGINT FROM dimensions WHERE workspace_id = {workspace_id} AND id = {dim_id}")
                    .scalar()
                    .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "One or more dimension references do not belong to this workspace",
                ));
            }
        }
        let loc_ids: HashSet<Uuid> = input
            .line_updates
            .iter()
            .filter_map(|u| u.location_dimension_id.flatten())
            .collect();
        for loc_id in loc_ids {
            let exists: Option<i64> = db::query!(
                "SELECT 1::BIGINT FROM dimensions
                 WHERE workspace_id = {workspace_id} AND id = {loc_id} AND dimension_type = 'location'"
            )
            .scalar()
            .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "One or more location dimension references do not belong to this workspace",
                ));
            }
        }

        let kind: TransactionKind = existing.transaction_type.parse().map_err(laravel::Error::msg)?;

        let header = if input.reference.is_some() && input.reference != existing.reference {
            let reference = input.reference;
            db::query!(
                "UPDATE journal_headers
                 SET reference = {reference}, updated_at = now()
                 WHERE id = {journal_id} AND workspace_id = {workspace_id} AND status = 'posted'
                 RETURNING id, workspace_id, entry_number, entry_date, transaction_type, status,
                           description, reference, currency_code, party_id,
                           reverses_journal_id, reversed_by_journal_id,
                           replaces_journal_id, amendment_reason,
                           idempotency_key, posted_at, posted_by, voided_at, voided_by,
                           created_by, created_at, updated_at"
            )
            .update_returning_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("Posted journal not found"))?
        } else {
            existing
        };

        for line_upd in &input.line_updates {
            let line_id = line_upd.line_id;
            let desc = line_upd.description.clone();
            let update_dim = line_upd.dimension_id.is_some();
            let dim_id = line_upd.dimension_id.flatten();
            let update_loc = line_upd.location_dimension_id.is_some();
            let loc_id = line_upd.location_dimension_id.flatten();

            let updated = match (update_dim, update_loc) {
                (true, true) => {
                    db::query!(
                        "UPDATE journal_lines
                         SET description = COALESCE({desc}, description),
                             dimension_id = {dim_id},
                             location_dimension_id = {loc_id},
                             updated_at = now()
                         WHERE id = {line_id} AND journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                    )
                    .update()
                    .await?
                }
                (true, false) => {
                    db::query!(
                        "UPDATE journal_lines
                         SET description = COALESCE({desc}, description),
                             dimension_id = {dim_id},
                             updated_at = now()
                         WHERE id = {line_id} AND journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                    )
                    .update()
                    .await?
                }
                (false, true) => {
                    db::query!(
                        "UPDATE journal_lines
                         SET description = COALESCE({desc}, description),
                             location_dimension_id = {loc_id},
                             updated_at = now()
                         WHERE id = {line_id} AND journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                    )
                    .update()
                    .await?
                }
                (false, false) => {
                    db::query!(
                        "UPDATE journal_lines
                         SET description = COALESCE({desc}, description),
                             updated_at = now()
                         WHERE id = {line_id} AND journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                    )
                    .update()
                    .await?
                }
            };

            if updated == 0 {
                return Err(laravel::Error::msg(format!(
                    "Journal line {line_id} not found on journal {journal_id}"
                )));
            }

            if update_dim && kind.cascades_analytical_tags() {
                db::query!(
                    "UPDATE journal_lines
                     SET dimension_id = {dim_id}, updated_at = now()
                     WHERE journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                )
                .update()
                .await?;
            }
            if update_loc && kind.cascades_analytical_tags() {
                db::query!(
                    "UPDATE journal_lines
                     SET location_dimension_id = {loc_id}, updated_at = now()
                     WHERE journal_header_id = {journal_id} AND workspace_id = {workspace_id}"
                )
                .update()
                .await?;
            }
        }

        let lines = Self::fetch_lines(journal_id).await?;

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.metadata_updated",
            journal_id,
            json!({ "entry_number": header.entry_number }),
        )
        .await?;

        Ok(JournalWithLines { header, lines })
    }

    /// Atomic amend-by-reversal: keeps the original posted, creates & posts an exact reversing
    /// journal (`reverses_journal_id = original.id`), links `original.reversed_by_journal_id`,
    /// and optionally creates & posts a replacement journal (`replaces_journal_id = original.id`).
    pub async fn amend_journal(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        original_id: Uuid,
        input: AmendJournalInput,
    ) -> laravel::Result<AmendJournalResult> {
        assert_operational_ledger_write_allowed(workspace_id).await?;
        Self::amend_journal_with_source(
            workspace_id,
            functional_currency,
            actor_user_id,
            original_id,
            input,
            "manual",
            None,
        )
        .await
    }

    /// Amends a migration-import journal through the same reversal machinery while recording
    /// immutable import provenance on the generated reversal at insert time.
    pub(crate) async fn amend_migration_import_journal(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        original_id: Uuid,
        input: AmendJournalInput,
        reversal_metadata: MigrationJournalReversalMetadata,
        _authority: &MigrationJournalWriteAuthority,
    ) -> laravel::Result<AmendJournalResult> {
        Self::amend_journal_with_source(
            workspace_id,
            functional_currency,
            actor_user_id,
            original_id,
            input,
            "import",
            Some((reversal_metadata.description, reversal_metadata.reference)),
        )
        .await
    }

    async fn amend_journal_with_source(
        workspace_id: Uuid,
        functional_currency: &str,
        actor_user_id: i64,
        original_id: Uuid,
        input: AmendJournalInput,
        source: &str,
        reversal_overrides: Option<(Option<String>, Option<String>)>,
    ) -> laravel::Result<AmendJournalResult> {
        let (reversal_description, reversal_reference) = reversal_overrides.unwrap_or((None, None));
        let reason = input.reason.trim().to_string();
        if reason.is_empty() {
            return Err(laravel::Error::msg("Amendment reason is required"));
        }

        let original = Self::fetch_header_for_update(workspace_id, original_id).await?;
        if original.status != "posted" {
            return Err(laravel::Error::msg("Only posted journals can be amended by reversal"));
        }
        if original.reversed_by_journal_id.is_some() {
            return Err(laravel::Error::msg("Journal has already been reversed"));
        }

        PeriodCloseService::assert_date_open(workspace_id, input.amendment_date).await?;
        Self::assert_not_in_finalized_reconciliation(original_id).await?;

        let orig_lines = Self::fetch_lines(original_id).await?;
        if orig_lines.len() < 2 {
            return Err(laravel::Error::msg("Original journal has fewer than two lines"));
        }

        let rev_entry_number = NumberSequenceService::next_number(workspace_id, "reversal", "REV-").await?;
        let rev_id = str::uuid();
        let rev_description = reversal_description
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("Reversal of {}: {}", original.entry_number, original.description));

        let amend_date = input.amendment_date;
        let orig_tx_type = original.transaction_type;
        let orig_reference = original.reference;
        let rev_reference = reversal_reference.or_else(|| orig_reference.clone());
        let orig_currency = original.currency_code;
        let orig_party_id = original.party_id;
        db::query!(
            "INSERT INTO journal_headers (
                 id, workspace_id, entry_number, entry_date, transaction_type, status,
                 description, reference, currency_code, party_id,
                 reverses_journal_id, amendment_reason, created_by, source
             )
             VALUES (
                 {rev_id}, {workspace_id}, {rev_entry_number}, {amend_date}, {orig_tx_type}, 'draft',
                 {rev_description}, {rev_reference}, {orig_currency}, {orig_party_id},
                 {original_id}, {reason}, {actor_user_id}, {source}
             )"
        )
        .insert()
        .await?;

        let reversed_resolved: Vec<ResolvedLine> = orig_lines
            .iter()
            .map(|l| ResolvedLine {
                account_id: l.account_id,
                description: l.description.clone(),
                debit: l.credit.clone(),
                credit: l.debit.clone(),
                currency_code: l.currency_code.clone(),
                exchange_rate: l.exchange_rate.clone(),
                foreign_debit: l.foreign_credit.clone(),
                foreign_credit: l.foreign_debit.clone(),
                party_id: l.party_id,
                tax_code_id: l.tax_code_id,
                dimension_id: l.dimension_id,
            })
            .collect();

        let orig_locs: Vec<LineNumberLocationRow> = db::query!(
            "SELECT line_number, location_dimension_id
             FROM journal_lines
             WHERE journal_header_id = {original_id} AND workspace_id = {workspace_id}
               AND location_dimension_id IS NOT NULL"
        )
        .select_as()
        .await?;

        let rev_lines = Self::insert_lines(workspace_id, rev_id, &reversed_resolved).await?;
        for row in orig_locs {
            if let Some(loc_id) = row.location_dimension_id {
                let ln = row.line_number;
                db::query!(
                    "UPDATE journal_lines
                     SET location_dimension_id = {loc_id}, updated_at = now()
                     WHERE journal_header_id = {rev_id}
                       AND workspace_id = {workspace_id}
                       AND line_number = {ln}"
                )
                .update()
                .await?;
            }
        }
        let rev_header = Self::transition_draft_to_posted(workspace_id, rev_id, actor_user_id).await?;

        db::query!(
            "UPDATE journal_headers
             SET reversed_by_journal_id = {rev_id}, updated_at = now()
             WHERE id = {original_id} AND workspace_id = {workspace_id}"
        )
        .update()
        .await?;

        let replacement = if let Some(rep_input) = input.replacement {
            PeriodCloseService::assert_date_open(workspace_id, rep_input.entry_date).await?;
            Self::validate_workspace_references(workspace_id, rep_input.party_id, &rep_input.lines).await?;
            let resolved_rep = Self::validate_and_resolve_lines(
                workspace_id,
                functional_currency,
                rep_input.transaction_type,
                rep_input.entry_date,
                &rep_input.currency_code,
                rep_input.exchange_rate,
                &rep_input.lines,
                true,
            )
            .await?;

            let (seq_key, prefix) = rep_input.transaction_type.sequence_key_and_prefix();
            let rep_number = NumberSequenceService::next_number(workspace_id, seq_key, prefix).await?;
            let rep_currency = normalize_currency(&rep_input.currency_code)?;
            let rep_id = str::uuid();
            let rep_tx_type = rep_input.transaction_type.as_str().to_string();
            let rep_desc = rep_input.description.trim().to_string();
            if rep_desc.is_empty() {
                return Err(laravel::Error::msg("Replacement journal description cannot be empty"));
            }

            let rep_entry_date = rep_input.entry_date;
            let rep_reference = rep_input.reference;
            let rep_party_id = rep_input.party_id;
            db::query!(
                "INSERT INTO journal_headers (
                     id, workspace_id, entry_number, entry_date, transaction_type, status,
                     description, reference, currency_code, party_id,
                     replaces_journal_id, amendment_reason, created_by, source
                 )
                 VALUES (
                     {rep_id}, {workspace_id}, {rep_number}, {rep_entry_date}, {rep_tx_type}, 'draft',
                     {rep_desc}, {rep_reference}, {rep_currency}, {rep_party_id},
                     {original_id}, {reason}, {actor_user_id}, {source}
                 )"
            )
            .insert()
            .await?;

            let rep_lines = Self::insert_lines(workspace_id, rep_id, &resolved_rep).await?;
            let rep_header = Self::transition_draft_to_posted(workspace_id, rep_id, actor_user_id).await?;
            Some(JournalWithLines {
                header: rep_header,
                lines: rep_lines,
            })
        } else {
            None
        };

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.amended",
            original_id,
            json!({
                "original_entry_number": original.entry_number,
                "reversal_id": rev_header.id,
                "replacement_id": replacement.as_ref().map(|r| r.header.id),
                "reason": reason,
            }),
        )
        .await?;

        crate::events::JournalAmended {
            workspace_id,
            original_journal_id: original_id,
            reversal_journal_id: rev_header.id,
            replacement_journal_id: replacement.as_ref().map(|r| r.header.id),
            occurred_at: crate::events::now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(AmendJournalResult {
            original_id,
            reversal: JournalWithLines {
                header: rev_header,
                lines: rev_lines,
            },
            replacement,
        })
    }

    pub async fn get_journal(workspace_id: Uuid, journal_id: Uuid) -> laravel::Result<JournalWithLines> {
        let header = Self::fetch_header(workspace_id, journal_id).await?;
        let lines = Self::fetch_lines(journal_id).await?;
        Ok(JournalWithLines { header, lines })
    }

    pub async fn list_journals(workspace_id: Uuid, filter: JournalListFilter) -> laravel::Result<Vec<JournalHeader>> {
        let status = filter.status;
        let tx_type = filter.transaction_type;
        let from_date = filter.from_date;
        let to_date = filter.to_date;
        db::query!(
            "SELECT id, workspace_id, entry_number, entry_date, transaction_type, status,
                    description, reference, currency_code, party_id,
                    reverses_journal_id, reversed_by_journal_id,
                    replaces_journal_id, amendment_reason,
                    idempotency_key, posted_at, posted_by, voided_at, voided_by,
                    created_by, created_at, updated_at
             FROM journal_headers
             WHERE workspace_id = {workspace_id}
               AND ({status}::TEXT IS NULL OR status = {status})
               AND ({tx_type}::TEXT IS NULL OR transaction_type = {tx_type})
               AND ({from_date}::DATE IS NULL OR entry_date >= {from_date})
               AND ({to_date}::DATE IS NULL OR entry_date <= {to_date})
             ORDER BY entry_date DESC, created_at DESC"
        )
        .select_as()
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn validate_and_resolve_lines(
        workspace_id: Uuid,
        functional_currency: &str,
        kind: TransactionKind,
        entry_date: Date,
        currency_code: &str,
        explicit_rate: Option<Decimal>,
        lines: &[JournalLineInput],
        require_balanced: bool,
    ) -> laravel::Result<Vec<ResolvedLine>> {
        if lines.len() < 2 {
            return Err(laravel::Error::msg("Journal entry requires at least two lines"));
        }

        let zero = Decimal::from(0_i64);
        let one = Decimal::from(1_i64);
        let tx_currency = normalize_currency(currency_code)?;
        let func_currency = normalize_currency(functional_currency)?;

        let rate = if tx_currency == func_currency {
            one.clone()
        } else if let Some(r) = explicit_rate {
            if r <= zero {
                return Err(laravel::Error::msg("Exchange rate must be positive"));
            }
            r.round(MONEY_SCALE)
        } else {
            ExchangeRateService::resolve_rate(workspace_id, &tx_currency, &func_currency, entry_date).await?
        };

        let mut account_ids: Vec<Uuid> = Vec::with_capacity(lines.len());
        let mut seen = HashSet::new();
        for l in lines {
            if seen.insert(l.account_id) {
                account_ids.push(l.account_id);
            }
        }

        let mut acct_types = std::collections::HashMap::new();
        let mut acct_numbers = std::collections::HashMap::new();
        for acct_id in account_ids {
            let row: Option<AccountCheckRow> = db::query!(
                "SELECT id, account_number, account_type, is_active
                 FROM accounts
                 WHERE id = {acct_id} AND workspace_id = {workspace_id}"
            )
            .select_one_as()
            .await?;

            let Some(row) = row else {
                return Err(laravel::Error::msg(format!(
                    "Account {acct_id} does not belong to this workspace"
                )));
            };
            if !row.is_active {
                return Err(laravel::Error::msg(format!(
                    "Account {acct_id} is inactive and cannot be used in a journal"
                )));
            }
            acct_types.insert(row.id, row.account_type);
            acct_numbers.insert(row.id, row.account_number);
        }

        if kind == TransactionKind::Transfer {
            if lines.len() != 2 {
                return Err(laravel::Error::msg("Transfer must contain strictly 2 lines"));
            }
            for l in lines {
                let ty = acct_types.get(&l.account_id).map(String::as_str).unwrap_or("");
                if ty != "asset" && ty != "liability" {
                    return Err(laravel::Error::msg(
                        "Transfer accounts must be asset or liability accounts",
                    ));
                }
            }
        }

        let mut foreign_debits_total = zero.clone();
        let mut foreign_credits_total = zero.clone();
        let mut resolved = Vec::with_capacity(lines.len());

        for line in lines {
            let f_debit = line.debit.round(MONEY_SCALE);
            let f_credit = line.credit.round(MONEY_SCALE);

            if f_debit < zero || f_credit < zero {
                return Err(laravel::Error::msg("Journal line amounts cannot be negative"));
            }
            if (f_debit > zero && f_credit > zero) || (f_debit == zero && f_credit == zero) {
                return Err(laravel::Error::msg(
                    "Each journal line must have strictly one positive side (debit or credit)",
                ));
            }

            foreign_debits_total = (&foreign_debits_total + &f_debit).round(MONEY_SCALE);
            foreign_credits_total = (&foreign_credits_total + &f_credit).round(MONEY_SCALE);

            let (func_debit, func_credit) = if tx_currency == func_currency {
                (f_debit.clone(), f_credit.clone())
            } else {
                (
                    (&f_debit * &rate).round(MONEY_SCALE),
                    (&f_credit * &rate).round(MONEY_SCALE),
                )
            };

            resolved.push(ResolvedLine {
                account_id: line.account_id,
                description: line.description.clone(),
                debit: func_debit,
                credit: func_credit,
                currency_code: tx_currency.clone(),
                exchange_rate: rate.clone(),
                foreign_debit: f_debit,
                foreign_credit: f_credit,
                party_id: line.party_id,
                tax_code_id: line.tax_code_id,
                dimension_id: line.dimension_id,
            });
        }

        // When the foreign-currency entry itself is balanced, allocate any sub-unit FX rounding
        // residual to the largest line on the shorter side so functional debits == functional credits.
        if tx_currency != func_currency && foreign_debits_total == foreign_credits_total {
            allocate_fx_rounding_residual(&mut resolved, &acct_numbers);
        }

        if require_balanced {
            if foreign_debits_total <= zero || foreign_debits_total != foreign_credits_total {
                return Err(laravel::Error::msg(format!(
                    "Journal is unbalanced in transaction currency ({tx_currency}): debit {foreign_debits_total} != credit {foreign_credits_total}"
                )));
            }
            let mut sum_d = zero.clone();
            let mut sum_c = zero.clone();
            for l in &resolved {
                sum_d = (&sum_d + &l.debit).round(MONEY_SCALE);
                sum_c = (&sum_c + &l.credit).round(MONEY_SCALE);
            }
            if sum_d <= zero || sum_d != sum_c {
                return Err(laravel::Error::msg(format!(
                    "Journal is unbalanced in functional currency ({func_currency}): debit {sum_d} != credit {sum_c}"
                )));
            }
        }

        Ok(resolved)
    }

    async fn insert_lines(
        workspace_id: Uuid,
        header_id: Uuid,
        lines: &[ResolvedLine],
    ) -> laravel::Result<Vec<JournalLine>> {
        let mut inserted = Vec::with_capacity(lines.len());
        for (idx, l) in lines.iter().enumerate() {
            let line_id = str::uuid();
            let line_number = i32::try_from(idx + 1).map_err(|_| laravel::Error::msg("Too many lines"))?;
            let account_id = l.account_id;
            let description = l.description.clone();
            let debit = l.debit.clone();
            let credit = l.credit.clone();
            let currency_code = l.currency_code.clone();
            let exchange_rate = l.exchange_rate.clone();
            let foreign_debit = l.foreign_debit.clone();
            let foreign_credit = l.foreign_credit.clone();
            let party_id = l.party_id;
            let tax_code_id = l.tax_code_id;
            let dimension_id = l.dimension_id;
            let row: JournalLine = db::query!(
                "INSERT INTO journal_lines (
                     id, workspace_id, journal_header_id, line_number, account_id, description,
                     debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit,
                     party_id, tax_code_id, dimension_id
                 )
                 VALUES (
                     {line_id}, {workspace_id}, {header_id}, {line_number}, {account_id}, {description},
                     {debit}, {credit}, {currency_code}, {exchange_rate}, {foreign_debit}, {foreign_credit},
                     {party_id}, {tax_code_id}, {dimension_id}
                 )
                 RETURNING id, workspace_id, journal_header_id, line_number, account_id, description,
                           debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit,
                           party_id, tax_code_id, dimension_id, created_at, updated_at"
            )
            .insert_returning_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("Failed to insert journal line"))?;
            inserted.push(row);
        }
        Ok(inserted)
    }

    async fn transition_draft_to_posted(
        workspace_id: Uuid,
        journal_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<JournalHeader> {
        let header: JournalHeader = db::query!(
            "UPDATE journal_headers
             SET status = 'posted', posted_at = now(), posted_by = {actor_user_id}, updated_at = now()
             WHERE id = {journal_id} AND workspace_id = {workspace_id} AND status = 'draft'
             RETURNING id, workspace_id, entry_number, entry_date, transaction_type, status,
                       description, reference, currency_code, party_id,
                       reverses_journal_id, reversed_by_journal_id,
                       replaces_journal_id, amendment_reason,
                       idempotency_key, posted_at, posted_by, voided_at, voided_by,
                       created_by, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to post journal"))?;

        Self::log_activity(
            workspace_id,
            actor_user_id,
            "journal.posted",
            journal_id,
            json!({ "entry_number": header.entry_number }),
        )
        .await?;

        crate::events::JournalPosted {
            workspace_id,
            journal_id: header.id,
            entry_number: header.entry_number.clone(),
            entry_date: header.entry_date.to_string(),
            transaction_type: header.transaction_type.clone(),
            occurred_at: crate::events::now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(header)
    }

    async fn fetch_header_for_update(workspace_id: Uuid, journal_id: Uuid) -> laravel::Result<JournalHeader> {
        PeriodCloseService::lock_workspace_for_share(workspace_id).await?;
        let header: Option<JournalHeader> = db::query!(
            "SELECT id, workspace_id, entry_number, entry_date, transaction_type, status,
                    description, reference, currency_code, party_id,
                    reverses_journal_id, reversed_by_journal_id,
                    replaces_journal_id, amendment_reason,
                    idempotency_key, posted_at, posted_by, voided_at, voided_by,
                    created_by, created_at, updated_at
             FROM journal_headers
             WHERE id = {journal_id} AND workspace_id = {workspace_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;

        header.ok_or_else(|| laravel::Error::msg("Journal entry not found"))
    }

    async fn fetch_header(workspace_id: Uuid, journal_id: Uuid) -> laravel::Result<JournalHeader> {
        let header: Option<JournalHeader> = db::query!(
            "SELECT id, workspace_id, entry_number, entry_date, transaction_type, status,
                    description, reference, currency_code, party_id,
                    reverses_journal_id, reversed_by_journal_id,
                    replaces_journal_id, amendment_reason,
                    idempotency_key, posted_at, posted_by, voided_at, voided_by,
                    created_by, created_at, updated_at
             FROM journal_headers
             WHERE id = {journal_id} AND workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?;

        header.ok_or_else(|| laravel::Error::msg("Journal entry not found"))
    }

    async fn fetch_lines(journal_id: Uuid) -> laravel::Result<Vec<JournalLine>> {
        db::query!(
            "SELECT id, workspace_id, journal_header_id, line_number, account_id, description,
                    debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit,
                    party_id, tax_code_id, dimension_id, created_at, updated_at
             FROM journal_lines
             WHERE journal_header_id = {journal_id}
             ORDER BY line_number ASC"
        )
        .select_as()
        .await
    }

    fn assert_lines_balanced(lines: &[JournalLine]) -> laravel::Result<()> {
        if lines.len() < 2 {
            return Err(laravel::Error::msg("Posted journal must contain at least two lines"));
        }
        let zero = Decimal::from(0_i64);
        let mut sum_d = zero.clone();
        let mut sum_c = zero.clone();
        let mut sum_fd = zero.clone();
        let mut sum_fc = zero.clone();
        for l in lines {
            sum_d = (&sum_d + &l.debit).round(MONEY_SCALE);
            sum_c = (&sum_c + &l.credit).round(MONEY_SCALE);
            sum_fd = (&sum_fd + &l.foreign_debit).round(MONEY_SCALE);
            sum_fc = (&sum_fc + &l.foreign_credit).round(MONEY_SCALE);
        }
        if sum_fd <= zero || sum_fd != sum_fc {
            return Err(laravel::Error::msg(format!(
                "Posted journal is unbalanced in foreign currency: debit {sum_fd} != credit {sum_fc}"
            )));
        }
        if sum_d <= zero || sum_d != sum_c {
            return Err(laravel::Error::msg(format!(
                "Posted journal is unbalanced: debit {sum_d} != credit {sum_c}"
            )));
        }
        Ok(())
    }

    async fn assert_line_accounts_active(workspace_id: Uuid, lines: &[JournalLine]) -> laravel::Result<()> {
        let unique_ids: HashSet<Uuid> = lines.iter().map(|l| l.account_id).collect();
        for account_id in unique_ids {
            let is_active: Option<bool> = db::query!(
                "SELECT is_active
                 FROM accounts
                 WHERE workspace_id = {workspace_id} AND id = {account_id}"
            )
            .scalar()
            .await?;

            match is_active {
                None => {
                    return Err(laravel::Error::msg(
                        "One or more journal line accounts do not belong to this workspace",
                    ));
                }
                Some(false) => {
                    return Err(laravel::Error::msg(format!(
                        "Cannot post to inactive account {account_id}"
                    )));
                }
                Some(true) => {}
            }
        }
        Ok(())
    }

    async fn validate_workspace_references(
        workspace_id: Uuid,
        header_party_id: Option<Uuid>,
        lines: &[JournalLineInput],
    ) -> laravel::Result<()> {
        let mut party_ids: HashSet<Uuid> = HashSet::new();
        if let Some(pid) = header_party_id {
            party_ids.insert(pid);
        }
        let mut tax_code_ids: HashSet<Uuid> = HashSet::new();
        let mut dimension_ids: HashSet<Uuid> = HashSet::new();

        for l in lines {
            if let Some(pid) = l.party_id {
                party_ids.insert(pid);
            }
            if let Some(tcid) = l.tax_code_id {
                tax_code_ids.insert(tcid);
            }
            if let Some(did) = l.dimension_id {
                dimension_ids.insert(did);
            }
        }

        for pid in party_ids {
            let exists: Option<i64> =
                db::query!("SELECT 1::BIGINT FROM parties WHERE workspace_id = {workspace_id} AND id = {pid}")
                    .scalar()
                    .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "One or more party references do not belong to this workspace",
                ));
            }
        }

        for tcid in tax_code_ids {
            let exists: Option<i64> =
                db::query!("SELECT 1::BIGINT FROM tax_codes WHERE workspace_id = {workspace_id} AND id = {tcid}")
                    .scalar()
                    .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "One or more tax code references do not belong to this workspace",
                ));
            }
        }

        for did in dimension_ids {
            let exists: Option<i64> =
                db::query!("SELECT 1::BIGINT FROM dimensions WHERE workspace_id = {workspace_id} AND id = {did}")
                    .scalar()
                    .await?;
            if exists.is_none() {
                return Err(laravel::Error::msg(
                    "One or more dimension references do not belong to this workspace",
                ));
            }
        }

        Ok(())
    }

    async fn assert_not_in_finalized_reconciliation(journal_id: Uuid) -> laravel::Result<()> {
        let cleared_in_finalized: bool = db::query!(
            "SELECT EXISTS(
                 SELECT 1
                 FROM reconciliation_matches rm
                 INNER JOIN journal_lines jl ON jl.id = rm.journal_line_id
                 INNER JOIN reconciliations r ON r.id = rm.reconciliation_id
                 WHERE jl.journal_header_id = {journal_id}
                   AND r.status = 'completed'
             )"
        )
        .scalar::<bool>()
        .await?
        .unwrap_or(false);

        if cleared_in_finalized {
            return Err(laravel::Error::msg(
                "Journal is cleared in a finalized reconciliation; reopen the reconciliation first",
            ));
        }

        Ok(())
    }

    async fn lookup_idempotent_journal(
        workspace_id: Uuid,
        operation: &str,
        idempotency_key: &str,
        request_hash: &str,
    ) -> laravel::Result<Option<JournalWithLines>> {
        #[derive(laravel::db::FromRow)]
        struct IdemRow {
            request_hash: String,
            response_body: Option<Value>,
        }

        // Journal idempotency keys are permanently unique in `journal_headers`, so their
        // replay metadata must be durable too. Pre-fix rows may carry a 24-hour expiry
        // timestamp; accepting them here is required for backwards-compatible exact replay.
        let row: Option<IdemRow> = db::query!(
            "SELECT request_hash, response_body
             FROM operation_idempotency
             WHERE workspace_id = {workspace_id}
               AND operation = {operation}
               AND idempotency_key = {idempotency_key}"
        )
        .select_one_as()
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        if row.request_hash != request_hash {
            return Err(laravel::Error::msg(
                "Idempotency key conflict: key was already used with a different payload",
            ));
        }

        let journal_id_str = row
            .response_body
            .as_ref()
            .and_then(|v| v.get("journal_id"))
            .and_then(Value::as_str)
            .ok_or_else(|| laravel::Error::msg("Corrupt idempotency record"))?;

        let journal_id = Uuid::parse_str(journal_id_str)
            .map_err(|e| laravel::Error::msg(format!("Invalid journal_id in idempotency record: {e}")))?;

        let journal_exists: bool = db::query!(
            "SELECT EXISTS(
                 SELECT 1
                 FROM journal_headers
                 WHERE workspace_id = {workspace_id} AND id = {journal_id}
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);

        if !journal_exists {
            // Pre-upgrade keyed drafts could be hard-deleted while replay metadata remained.
            // Retire only that orphaned row so exact recreation can proceed coherently.
            db::query!(
                "DELETE FROM operation_idempotency
                 WHERE workspace_id = {workspace_id}
                   AND operation = {operation}
                   AND idempotency_key = {idempotency_key}"
            )
            .delete()
            .await?;
            return Ok(None);
        }

        Ok(Some(Self::get_journal(workspace_id, journal_id).await?))
    }

    async fn record_idempotency(
        workspace_id: Uuid,
        operation: &str,
        idempotency_key: &str,
        request_hash: &str,
        journal_id: Uuid,
    ) -> laravel::Result<()> {
        let id = str::uuid();
        let body = json!({ "journal_id": journal_id.to_string() });
        // `expires_at` is schema-required, but journal replay rows are permanent because
        // the journal-side key uniqueness is permanent.
        db::query!(
            "INSERT INTO operation_idempotency (
                 id, workspace_id, operation, idempotency_key, request_hash,
                 response_status, response_body, expires_at
             )
             VALUES (
                 {id}, {workspace_id}, {operation}, {idempotency_key}, {request_hash},
                 201, {body}, TIMESTAMPTZ 'infinity'
             )
             ON CONFLICT (workspace_id, operation, idempotency_key) DO NOTHING"
        )
        .insert()
        .await?;
        Ok(())
    }

    async fn log_activity(
        workspace_id: Uuid,
        actor_user_id: i64,
        action: &str,
        entity_id: Uuid,
        metadata: Value,
    ) -> laravel::Result<()> {
        let log_id = str::uuid();
        db::query!(
            "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
             VALUES ({log_id}, {workspace_id}, {actor_user_id}, {action}, 'journal', {entity_id}, {metadata})"
        )
        .insert()
        .await?;
        Ok(())
    }
}

/// Allocates any sub-unit FX rounding residual (`sum_debit - sum_credit`) onto the largest line
/// of the shorter side so a balanced foreign-currency journal always balances in functional currency.
/// Exact amount ties use the canonical ascending stable line identity below, never input position:
/// account number, account UUID, exact foreign debit, exact foreign credit, party UUID, tax-code UUID,
/// dimension UUID, then description (`None` sorts before `Some` for optional values). Dimension and
/// description are allocation-time input identity only; later metadata edits never re-run allocation.
/// Lines identical in all of those attributes are interchangeable to this engine. Callers that attach
/// additional out-of-band line identity after posting must canonicalize input order before calling.
fn compare_rounding_residual_identity(
    left: &ResolvedLine,
    right: &ResolvedLine,
    account_numbers: &std::collections::HashMap<Uuid, String>,
) -> std::cmp::Ordering {
    account_number_for_rounding_tie_break(left, account_numbers)
        .cmp(account_number_for_rounding_tie_break(right, account_numbers))
        .then_with(|| left.account_id.cmp(&right.account_id))
        .then_with(|| left.foreign_debit.cmp(&right.foreign_debit))
        .then_with(|| left.foreign_credit.cmp(&right.foreign_credit))
        .then_with(|| left.party_id.cmp(&right.party_id))
        .then_with(|| left.tax_code_id.cmp(&right.tax_code_id))
        .then_with(|| left.dimension_id.cmp(&right.dimension_id))
        .then_with(|| left.description.cmp(&right.description))
}

fn account_number_for_rounding_tie_break<'a>(
    line: &ResolvedLine,
    account_numbers: &'a std::collections::HashMap<Uuid, String>,
) -> &'a str {
    account_numbers
        .get(&line.account_id)
        .expect("validated journal line account number")
}

fn allocate_fx_rounding_residual(
    lines: &mut [ResolvedLine],
    account_numbers: &std::collections::HashMap<Uuid, String>,
) {
    let zero = Decimal::from(0_i64);
    let mut sum_d = zero.clone();
    let mut sum_c = zero.clone();
    for l in lines.iter() {
        sum_d = (&sum_d + &l.debit).round(MONEY_SCALE);
        sum_c = (&sum_c + &l.credit).round(MONEY_SCALE);
    }

    if sum_d == sum_c {
        return;
    }

    if sum_d > sum_c {
        let diff = (&sum_d - &sum_c).round(MONEY_SCALE);
        if let Some(target) = lines.iter_mut().filter(|l| l.credit > zero).max_by(|a, b| {
            // Reverse the ascending identity order so `max_by` selects its first canonical element.
            a.credit
                .cmp(&b.credit)
                .then_with(|| compare_rounding_residual_identity(a, b, account_numbers).reverse())
        }) {
            target.credit = (&target.credit + &diff).round(MONEY_SCALE);
        }
    } else {
        let diff = (&sum_c - &sum_d).round(MONEY_SCALE);
        if let Some(target) = lines.iter_mut().filter(|l| l.debit > zero).max_by(|a, b| {
            // Reverse the ascending identity order so `max_by` selects its first canonical element.
            a.debit
                .cmp(&b.debit)
                .then_with(|| compare_rounding_residual_identity(a, b, account_numbers).reverse())
        }) {
            target.debit = (&target.debit + &diff).round(MONEY_SCALE);
        }
    }
}

fn compute_request_hash(input: &CreateJournalInput, post_immediately: bool) -> laravel::Result<String> {
    let payload = json!({
        "entry_date": input.entry_date.to_string(),
        "transaction_type": input.transaction_type.as_str(),
        "description": input.description,
        "reference": input.reference,
        "currency_code": input.currency_code,
        "exchange_rate": input.exchange_rate.as_ref().map(ToString::to_string),
        "party_id": input.party_id,
        "post_immediately": post_immediately,
        "lines": input.lines.iter().map(|l| json!({
            "account_id": l.account_id,
            "description": l.description,
            "debit": l.debit.to_string(),
            "credit": l.credit.to_string(),
            "party_id": l.party_id,
            "tax_code_id": l.tax_code_id,
            "dimension_id": l.dimension_id,
        })).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&payload).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    Ok(hex::encode(hasher.finalize()))
}
