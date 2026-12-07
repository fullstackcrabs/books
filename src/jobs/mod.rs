use laravel::crypt;
use laravel::db;
use laravel::http::client;
use laravel::queue::{Queueable, job};
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::http::outbound::pin_to_checked_addrs;
use crate::models::WorkspaceRole;
use crate::tenancy::{with_admin_context, with_workspace_context};
use crate::webhooks::{WebhookService, sign_payload, verify_delivery_target_ssrf};

#[derive(Debug, Clone, Queueable)]
pub struct DeliverWebhookJob {
    pub workspace_id: Uuid,
    pub delivery_id: Uuid,
}

#[job(queue = "webhooks", tries = 5)]
impl DeliverWebhookJob {
    pub async fn handle(self) -> laravel::Result<()> {
        let ws_id = self.workspace_id;
        let delivery_id = self.delivery_id;

        #[derive(db::FromRow)]
        struct DeliveryRow {
            webhook_endpoint_id: Uuid,
            event_name: String,
            payload: Value,
            attempt_count: i32,
        }

        let loaded = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
            let delivery: Option<DeliveryRow> = db::query!(
                "SELECT webhook_endpoint_id, event_name, payload, attempt_count
                 FROM webhook_deliveries
                 WHERE id = {delivery_id} AND workspace_id = {ws_id}"
            )
            .select_one_as()
            .await?;

            let Some(delivery) = delivery else {
                return Ok(None);
            };
            let endpoint = WebhookService::fetch_endpoint_for_delivery(ws_id, delivery.webhook_endpoint_id).await?;
            Ok(Some((delivery, endpoint)))
        })
        .await?;

        let Some((delivery, endpoint)) = loaded else {
            return Ok(());
        };

        if endpoint.deleted_at.is_some() || !endpoint.is_active {
            let inactive_reason = if endpoint.deleted_at.is_some() {
                "Webhook endpoint is deleted"
            } else {
                "Webhook endpoint is inactive"
            };
            with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                db::query!(
                    "UPDATE webhook_deliveries
                     SET status = 'failed', last_error = {inactive_reason}, updated_at = now()
                     WHERE id = {delivery_id} AND workspace_id = {ws_id}"
                )
                .update()
                .await?;
                Ok(())
            })
            .await?;
            return Ok(());
        }

        let target = match verify_delivery_target_ssrf(&endpoint.url, false).await {
            Ok(target) => target,
            Err(ssrf_err) => {
                let err_msg = ssrf_err.to_string();
                with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                    db::query!(
                        "UPDATE webhook_deliveries
                     SET status = 'failed',
                         attempt_count = attempt_count + 1,
                         last_error = {err_msg},
                         updated_at = now()
                     WHERE id = {delivery_id} AND workspace_id = {ws_id}"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await?;
                return Ok(());
            }
        };

        let secret = crypt::decrypt_string(&endpoint.signing_secret_encrypted)?;
        let raw_body = serde_json::to_string(&delivery.payload)?;
        let ts = Timestamp::now().as_second();
        let signature = sign_payload(&secret, ts, &raw_body);

        let response = pin_to_checked_addrs(client::post(&endpoint.url), &target)
            .header("x-books-event", &delivery.event_name)
            .header("x-books-delivery-id", delivery_id.to_string())
            .header("x-books-timestamp", ts.to_string())
            .header("x-books-signature", signature)
            .body(raw_body, "application/json")
            .await;

        let next_attempt = delivery.attempt_count + 1;
        match response {
            Ok(resp) if resp.successful() => {
                let code = resp.status().as_u16() as i16;
                with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                    db::query!(
                        "UPDATE webhook_deliveries
                         SET status = 'delivered',
                             attempt_count = {next_attempt},
                             last_http_status = {code},
                             last_error = NULL,
                             delivered_at = now(),
                             updated_at = now()
                         WHERE id = {delivery_id} AND workspace_id = {ws_id}"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await?;
                Ok(())
            }
            Ok(resp) => {
                let status_u16 = resp.status().as_u16();
                let code = status_u16 as i16;
                let retryable = status_u16 >= 500 || matches!(status_u16, 408 | 409 | 429);
                let err_msg = format!("Webhook target returned HTTP {status_u16}");
                let new_status = if !retryable || next_attempt >= 5 {
                    "failed"
                } else {
                    "pending"
                };

                with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                    db::query!(
                        "UPDATE webhook_deliveries
                         SET status = {new_status},
                             attempt_count = {next_attempt},
                             last_http_status = {code},
                             last_error = {err_msg},
                             updated_at = now()
                         WHERE id = {delivery_id} AND workspace_id = {ws_id}"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await?;

                if retryable {
                    Err(laravel::Error::msg(format!(
                        "Retryable webhook delivery failure (HTTP {status_u16})"
                    )))
                } else {
                    // Fail fast on non-retryable 4xx
                    Ok(())
                }
            }
            Err(err) => {
                let err_msg = err.to_string();
                let new_status = if next_attempt >= 5 { "failed" } else { "pending" };
                with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                    db::query!(
                        "UPDATE webhook_deliveries
                         SET status = {new_status},
                             attempt_count = {next_attempt},
                             last_error = {err_msg},
                             updated_at = now()
                         WHERE id = {delivery_id} AND workspace_id = {ws_id}"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await?;
                Err(laravel::Error::msg(format!("Webhook transport error: {err}")))
            }
        }
    }
}

#[derive(Debug, Clone, Queueable)]
pub struct ProcessInboundWebhookJob {
    pub inbound_event_id: Uuid,
}

#[job(queue = "webhooks", tries = 3)]
impl ProcessInboundWebhookJob {
    pub async fn handle(self) -> laravel::Result<()> {
        let event_id = self.inbound_event_id;

        #[derive(db::FromRow)]
        struct InboundRow {
            provider: String,
            external_event_id: String,
            workspace_id: Option<Uuid>,
            event_type: String,
        }

        let row: Option<InboundRow> = with_admin_context(async move || {
            db::query!(
                "SELECT provider, external_event_id, workspace_id, event_type
                 FROM inbound_webhook_events
                 WHERE id = {event_id}"
            )
            .select_one_as()
            .await
        })
        .await?;

        let Some(row) = row else {
            return Ok(());
        };

        if let Some(ws_id) = row.workspace_id {
            let log_id = str::uuid();
            let meta = json!({
                "inbound_event_id": event_id,
                "provider": row.provider,
                "external_event_id": row.external_event_id,
                "event_type": row.event_type,
            });
            with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
                db::query!(
                    "INSERT INTO activity_logs (id, workspace_id, actor_user_id, action, entity_type, entity_id, metadata)
                     VALUES ({log_id}, {ws_id}, NULL, 'webhook.inbound_processed', 'inbound_webhook', {event_id}, {meta})"
                )
                .insert()
                .await?;
                Ok(())
            })
            .await?;
        }

        with_admin_context(async move || {
            db::query!(
                "UPDATE inbound_webhook_events
                 SET status = 'processed', processed_at = now()
                 WHERE id = {event_id}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await
    }
}

#[derive(Debug, Clone, Queueable)]
pub struct ExtractStatementJob {
    pub workspace_id: Uuid,
    pub extraction_id: Uuid,
}

// Pages are read one after another. A provider call is capped at four minutes
// including its internal retries, and a job retry resumes from the first unread page.
#[job(queue = "ai", tries = 3, backoff = 30.seconds(), timeout = 15.minutes())]
impl ExtractStatementJob {
    pub async fn handle(self) -> laravel::Result<()> {
        crate::statement_reading::StatementReading::run(self.workspace_id, self.extraction_id).await?;
        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        crate::statement_reading::StatementReading::abandon(self.workspace_id, self.extraction_id, error).await
    }
}
