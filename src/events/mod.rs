use laravel::event::Event;
use laravel::str::Uuid;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "journal.posted", private = "workspaces.{workspace_id}"))]
pub struct JournalPosted {
    pub workspace_id: Uuid,
    pub journal_id: Uuid,
    pub entry_number: String,
    pub entry_date: String,
    pub transaction_type: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "journal.voided", private = "workspaces.{workspace_id}"))]
pub struct JournalVoided {
    pub workspace_id: Uuid,
    pub journal_id: Uuid,
    pub entry_number: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "journal.amended", private = "workspaces.{workspace_id}"))]
pub struct JournalAmended {
    pub workspace_id: Uuid,
    pub original_journal_id: Uuid,
    pub reversal_journal_id: Uuid,
    pub replacement_journal_id: Option<Uuid>,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "reconciliation.updated", private = "workspaces.{workspace_id}"))]
pub struct ReconciliationUpdated {
    pub workspace_id: Uuid,
    pub reconciliation_id: Uuid,
    pub financial_account_id: Uuid,
    pub action: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "reconciliation.finalized", private = "workspaces.{workspace_id}"))]
pub struct ReconciliationFinalized {
    pub workspace_id: Uuid,
    pub reconciliation_id: Uuid,
    pub financial_account_id: Uuid,
    pub statement_end_date: String,
    pub cleared_balance: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "period.closed", private = "workspaces.{workspace_id}"))]
pub struct PeriodClosed {
    pub workspace_id: Uuid,
    pub books_closed_through: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "period.reopened", private = "workspaces.{workspace_id}"))]
pub struct PeriodReopened {
    pub workspace_id: Uuid,
    pub books_closed_through: Option<String>,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "account.updated", private = "workspaces.{workspace_id}"))]
pub struct AccountUpdated {
    pub workspace_id: Uuid,
    pub account_id: Uuid,
    pub action: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "category_mapping.updated", private = "workspaces.{workspace_id}"))]
pub struct CategoryMappingUpdated {
    pub workspace_id: Uuid,
    pub mapping_id: Uuid,
    pub mapping_type: String,
    pub source_key: String,
    pub account_id: Uuid,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "member.updated", private = "workspaces.{workspace_id}"))]
pub struct MemberUpdated {
    pub workspace_id: Uuid,
    pub member_user_id: i64,
    pub action: String,
    pub role: Option<String>,
    pub occurred_at: String,
}

pub fn now_iso8601() -> String {
    laravel::time::Timestamp::now().to_string()
}

#[derive(Debug, Clone, Serialize, Event)]
#[event(broadcast(name = "statement_extraction.updated", private = "workspaces.{workspace_id}"))]
pub struct StatementExtractionUpdated {
    pub workspace_id: Uuid,
    pub extraction_id: Uuid,
    pub status: String,
    pub occurred_at: String,
}
