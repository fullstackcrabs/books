use laravel::db;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::json;

use crate::events::{PeriodClosed, PeriodReopened, now_iso8601};

pub struct PeriodCloseService;

impl PeriodCloseService {
    /// Locks the workspace row at the canonical period/currency guard level before a mutation
    /// takes row-level journal locks. Reacquisition inside one transaction is reentrant.
    pub(crate) async fn lock_workspace_for_share(workspace_id: Uuid) -> laravel::Result<()> {
        db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR SHARE")
            .statement()
            .await?;
        Ok(())
    }

    /// Centralized period-lock guard. Selects the workspace row `FOR SHARE` inside the active
    /// transaction so a concurrent period close cannot race a posting/amendment.
    pub async fn assert_date_open(workspace_id: Uuid, date: Date) -> laravel::Result<()> {
        let closed_through: Option<Date> = db::query!(
            "SELECT books_closed_through
             FROM workspaces
             WHERE id = {workspace_id}
             FOR SHARE"
        )
        .scalar()
        .await?
        .flatten();

        if let Some(closed) = closed_through
            && date <= closed
        {
            return Err(laravel::Error::msg(format!(
                "Period locked: date {date} is on or before books_closed_through ({closed})"
            )));
        }

        Ok(())
    }

    /// Checks BOTH `old_date` and `new_date` so drafts cannot be moved out of or into a closed period.
    pub async fn assert_date_change_open(workspace_id: Uuid, old_date: Date, new_date: Date) -> laravel::Result<()> {
        Self::assert_date_open(workspace_id, old_date).await?;
        if new_date != old_date {
            Self::assert_date_open(workspace_id, new_date).await?;
        }
        Ok(())
    }

    /// Advances `books_closed_through` forward to `closed_through` and writes an immutable audit log.
    pub async fn close_period(workspace_id: Uuid, closed_through: Date, actor_user_id: i64) -> laravel::Result<Date> {
        let current: Option<Date> = db::query!(
            "SELECT books_closed_through
             FROM workspaces
             WHERE id = {workspace_id}
             FOR UPDATE"
        )
        .scalar()
        .await?
        .flatten();

        if let Some(prev) = current
            && closed_through < prev
        {
            return Err(laravel::Error::msg(format!(
                "Cannot close period to {closed_through} earlier than current closed date {prev}; use reopen instead"
            )));
        }

        db::query!(
            "UPDATE workspaces
             SET books_closed_through = {closed_through}, updated_at = now()
             WHERE id = {workspace_id}"
        )
        .update()
        .await?;

        let log_id = str::uuid();
        let meta = json!({
            "previous_closed_through": current.map(|d| d.to_string()),
            "new_closed_through": closed_through.to_string(),
        });
        db::query!(
            "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
             VALUES ({log_id}, {workspace_id}, {actor_user_id}, 'period.closed', 'workspace', {workspace_id}, {meta})"
        )
        .insert()
        .await?;

        PeriodClosed {
            workspace_id,
            books_closed_through: closed_through.to_string(),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(closed_through)
    }

    /// Reopens books by moving `books_closed_through` backward (or clearing to `None`) with a required reason.
    pub async fn reopen_period(
        workspace_id: Uuid,
        new_closed_through: Option<Date>,
        reason: &str,
        actor_user_id: i64,
    ) -> laravel::Result<Option<Date>> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(laravel::Error::msg("A reason is required to reopen a closed period"));
        }

        let current: Option<Date> = db::query!(
            "SELECT books_closed_through
             FROM workspaces
             WHERE id = {workspace_id}
             FOR UPDATE"
        )
        .scalar()
        .await?
        .flatten();

        let Some(prev) = current else {
            return Err(laravel::Error::msg("No period is currently closed"));
        };

        if let Some(target) = new_closed_through
            && target >= prev
        {
            return Err(laravel::Error::msg(format!(
                "Reopen target {target} must be earlier than current closed date {prev}"
            )));
        }

        db::query!(
            "UPDATE workspaces
             SET books_closed_through = {new_closed_through}, updated_at = now()
             WHERE id = {workspace_id}"
        )
        .update()
        .await?;

        let log_id = str::uuid();
        let meta = json!({
            "previous_closed_through": prev.to_string(),
            "new_closed_through": new_closed_through.map(|d| d.to_string()),
            "reason": reason,
        });
        db::query!(
            "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
             VALUES ({log_id}, {workspace_id}, {actor_user_id}, 'period.reopened', 'workspace', {workspace_id}, {meta})"
        )
        .insert()
        .await?;

        PeriodReopened {
            workspace_id,
            books_closed_through: new_closed_through.map(|d| d.to_string()),
            occurred_at: now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(new_closed_through)
    }
}
