use laravel::event::{Event, listener};
use serde_json::json;

use crate::events::{
    AccountUpdated, CategoryMappingUpdated, JournalAmended, JournalPosted, JournalVoided, MemberUpdated, PeriodClosed,
    PeriodReopened, ReconciliationFinalized, ReconciliationUpdated,
};
use crate::webhooks::WebhookService;

#[listener]
pub async fn webhook_on_journal_posted(event: Event<JournalPosted>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "journal.posted",
        json!({
            "journal_id": event.journal_id,
            "entry_number": event.entry_number,
            "entry_date": event.entry_date,
            "transaction_type": event.transaction_type,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_journal_voided(event: Event<JournalVoided>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "journal.voided",
        json!({
            "journal_id": event.journal_id,
            "entry_number": event.entry_number,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_journal_amended(event: Event<JournalAmended>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "journal.amended",
        json!({
            "original_journal_id": event.original_journal_id,
            "reversal_journal_id": event.reversal_journal_id,
            "replacement_journal_id": event.replacement_journal_id,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_reconciliation_finalized(event: Event<ReconciliationFinalized>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "reconciliation.finalized",
        json!({
            "reconciliation_id": event.reconciliation_id,
            "financial_account_id": event.financial_account_id,
            "statement_end_date": event.statement_end_date,
            "cleared_balance": event.cleared_balance,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_period_closed(event: Event<PeriodClosed>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "period.closed",
        json!({
            "books_closed_through": event.books_closed_through,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_period_reopened(event: Event<PeriodReopened>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "period.reopened",
        json!({
            "books_closed_through": event.books_closed_through,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_reconciliation_updated(event: Event<ReconciliationUpdated>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "reconciliation.updated",
        json!({
            "reconciliation_id": event.reconciliation_id,
            "financial_account_id": event.financial_account_id,
            "action": event.action,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_account_updated(event: Event<AccountUpdated>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "account.updated",
        json!({
            "account_id": event.account_id,
            "action": event.action,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_category_mapping_updated(event: Event<CategoryMappingUpdated>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "category_mapping.updated",
        json!({
            "mapping_id": event.mapping_id,
            "mapping_type": event.mapping_type,
            "source_key": event.source_key,
            "account_id": event.account_id,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}

#[listener]
pub async fn webhook_on_member_updated(event: Event<MemberUpdated>) -> laravel::Result<()> {
    WebhookService::enqueue_for_event(
        event.workspace_id,
        "member.updated",
        json!({
            "member_user_id": event.member_user_id,
            "role": event.role,
            "action": event.action,
            "occurred_at": event.occurred_at,
        }),
    )
    .await?;
    Ok(())
}
