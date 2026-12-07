use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

#[model]
pub struct WebhookEndpoint {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub url: String,
    pub description: Option<String>,
    #[serde(skip)]
    pub secret_hash: String,
    #[serde(skip)]
    pub signing_secret_encrypted: String,
    pub secret_last4: String,
    pub is_active: bool,
    pub deleted_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct WebhookDelivery {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub webhook_endpoint_id: Uuid,
    pub event_name: String,
    pub status: String,
    pub attempt_count: i32,
    pub last_http_status: Option<i16>,
    pub last_error: Option<String>,
    pub next_retry_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
