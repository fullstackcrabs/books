use laravel::db;
use laravel::str::{self, Uuid};

use crate::ai::errors::AiError;
use crate::tenancy::with_admin_context;

#[derive(db::FromRow)]
struct BudgetRow {
    over_requests: bool,
    over_spend: bool,
}

/// Fails with `AiError::Budget` once this calendar month's invocations reach the workspace's
/// request cap or dollar budget. Unset limits mean unlimited.
pub async fn ensure_within_budget(workspace_id: Uuid) -> laravel::Result<Result<(), AiError>> {
    let row: Option<BudgetRow> = with_admin_context(async move || {
        db::query!(
            "SELECT
                 COALESCE(w.ai_monthly_request_cap <= usage.requests, false) AS over_requests,
                 COALESCE(w.ai_monthly_budget_usd <= usage.spend, false) AS over_spend
             FROM workspaces w
             CROSS JOIN LATERAL (
                 SELECT COUNT(*)::bigint AS requests, COALESCE(SUM(cost_usd), 0) AS spend
                 FROM ai_invocations i
                 WHERE i.workspace_id = w.id
                   AND i.status <> 'rejected'
                   AND i.created_at >= date_trunc('month', now())
             ) usage
             WHERE w.id = {workspace_id}"
        )
        .select_one_as()
        .await
    })
    .await?;

    Ok(match row {
        Some(row) if row.over_requests || row.over_spend => Err(AiError::Budget),
        _ => Ok(()),
    })
}

/// One `ai_invocations` row per provider attempt. Prompts and replies are never stored.
pub struct Invocation<'a> {
    pub workspace_id: Uuid,
    pub user_id: Option<i64>,
    pub task: &'a str,
    pub capability: &'a str,
    pub connection_id: Option<Uuid>,
    pub model_id: Option<Uuid>,
    pub error: Option<&'a AiError>,
    pub tokens_in: Option<i32>,
    pub tokens_out: Option<i32>,
    pub latency_ms: i32,
}

pub async fn record(invocation: Invocation<'_>) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let Invocation {
        workspace_id,
        user_id,
        connection_id,
        model_id,
        tokens_in,
        tokens_out,
        latency_ms,
        ..
    } = invocation;
    let task = invocation.task.to_string();
    let capability = invocation.capability.to_string();
    let status = match invocation.error {
        None => "ok",
        Some(AiError::Budget | AiError::Unconfigured(_)) => "rejected",
        Some(_) => "error",
    }
    .to_string();
    let error_class = invocation.error.map(|error| error.class().to_string());

    with_admin_context(async move || {
        db::query!(
            "INSERT INTO ai_invocations
                 (id, workspace_id, user_id, task, capability, connection_id, model_id, status,
                  error_class, tokens_in, tokens_out, cost_usd, latency_ms)
             SELECT {id}, {workspace_id}, {user_id}, {task}, {capability}, {connection_id}, {model_id},
                    {status}, {error_class}, {tokens_in}, {tokens_out},
                    (SELECT (COALESCE({tokens_in}::numeric * m.input_price_per_mtok, 0)
                           + COALESCE({tokens_out}::numeric * m.output_price_per_mtok, 0)) / 1000000
                     FROM ai_models m
                     WHERE m.id = {model_id} AND m.workspace_id = {workspace_id}
                       AND (m.input_price_per_mtok IS NOT NULL OR m.output_price_per_mtok IS NOT NULL)),
                    {latency_ms}"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    Ok(id)
}
