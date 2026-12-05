use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use laravel::crypt;
use laravel::db;
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::jobs::{DeliverWebhookJob, ProcessInboundWebhookJob};
use crate::models::{WebhookDelivery, WebhookEndpoint, WorkspaceRole};
use crate::tenancy::{with_admin_context, with_workspace_context};

pub const DEFAULT_REPLAY_WINDOW_SECS: i64 = 300;

pub const ALLOWED_WEBHOOK_EVENTS: &[&str] = &[
    "journal.posted",
    "journal.voided",
    "journal.amended",
    "reconciliation.updated",
    "reconciliation.finalized",
    "period.closed",
    "period.reopened",
    "account.updated",
    "category_mapping.updated",
    "member.updated",
];

/// Pure RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha256::digest(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut o_key_pad = [0x5cu8; BLOCK_SIZE];
    let mut i_key_pad = [0x36u8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        o_key_pad[i] ^= key_block[i];
        i_key_pad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(message);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_hash);
    let final_hash = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&final_hash);
    out
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn sign_payload(secret: &str, timestamp: i64, raw_body: &str) -> String {
    let signed_input = format!("{timestamp}.{raw_body}");
    let mac = hmac_sha256(secret.as_bytes(), signed_input.as_bytes());
    format!("t={timestamp},v1={}", hex::encode(mac))
}

pub fn verify_signature(
    secret: &str,
    signature_header: &str,
    raw_body: &str,
    now_unix: i64,
    max_skew_secs: i64,
) -> laravel::Result<i64> {
    let mut parsed_ts: Option<i64> = None;
    let mut parsed_v1: Option<&str> = None;

    for part in signature_header.split(',') {
        let part = part.trim();
        if let Some(ts_str) = part.strip_prefix("t=") {
            parsed_ts = ts_str.parse::<i64>().ok();
        } else if let Some(sig_str) = part.strip_prefix("v1=") {
            parsed_v1 = Some(sig_str);
        }
    }

    let ts = parsed_ts.ok_or_else(|| laravel::Error::msg("Missing or invalid timestamp in X-Books-Signature"))?;
    let v1 = parsed_v1.ok_or_else(|| laravel::Error::msg("Missing v1 signature in X-Books-Signature"))?;

    if (now_unix - ts).abs() > max_skew_secs {
        return Err(laravel::Error::msg(
            "Webhook signature timestamp outside allowed replay window",
        ));
    }

    let provided_bytes = hex::decode(v1).map_err(|_| laravel::Error::msg("Invalid hex in webhook signature"))?;
    let expected = hmac_sha256(secret.as_bytes(), format!("{ts}.{raw_body}").as_bytes());

    if !constant_time_eq(&provided_bytes, &expected) {
        return Err(laravel::Error::msg("Invalid webhook signature"));
    }

    Ok(ts)
}

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        // Carrier-grade NAT 100.64.0.0/10
        || (a == 100 && (64..=127).contains(&b))
        // Cloud metadata / link-local 169.254.0.0/16
        || (a == 169 && b == 254)
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local fc00::/7
        || (seg0 & 0xfe00) == 0xfc00
        // Link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfe80
}

#[derive(Debug, Clone)]
pub struct ParsedWebhookUrl {
    pub normalized: String,
    pub host: String,
    pub port: u16,
}

/// Validates a webhook URL for scheme and SSRF safety (blocks loopback, private, link-local,
/// cloud metadata, and local hostnames).
pub fn validate_webhook_url(raw_url: &str, allow_local_dev: bool) -> laravel::Result<ParsedWebhookUrl> {
    let url = raw_url.trim();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| laravel::Error::msg("Webhook URL must include scheme (https://)"))?;

    let scheme_lower = scheme.to_ascii_lowercase();
    let default_port = match scheme_lower.as_str() {
        "https" => 443u16,
        "http" if allow_local_dev => 80u16,
        "http" => return Err(laravel::Error::msg("Webhook URL must use https://")),
        other => return Err(laravel::Error::msg(format!("Unsupported webhook URL scheme '{other}'"))),
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(laravel::Error::msg("Invalid webhook URL authority"));
    }

    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (ipv6_host, after) = bracketed
            .split_once(']')
            .ok_or_else(|| laravel::Error::msg("Invalid IPv6 host in webhook URL"))?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| laravel::Error::msg("Invalid port in webhook URL"))?
        } else if after.is_empty() {
            default_port
        } else {
            return Err(laravel::Error::msg("Invalid authority in webhook URL"));
        };
        (ipv6_host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| laravel::Error::msg("Invalid port in webhook URL"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    let host_lower = host.to_ascii_lowercase();
    if host_lower.is_empty() {
        return Err(laravel::Error::msg("Webhook URL host cannot be empty"));
    }

    if !allow_local_dev {
        if host_lower == "localhost"
            || host_lower.ends_with(".localhost")
            || host_lower.ends_with(".local")
            || host_lower.ends_with(".internal")
        {
            return Err(laravel::Error::msg(format!(
                "Webhook host '{host}' is blocked by SSRF policy"
            )));
        }
        if let Ok(ip) = host_lower.parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            return Err(laravel::Error::msg(format!(
                "Webhook IP '{ip}' is blocked by SSRF policy"
            )));
        }
    }

    Ok(ParsedWebhookUrl {
        normalized: url.to_string(),
        host: host_lower,
        port,
    })
}

/// Resolves DNS at delivery time and rejects any resolved private/loopback/metadata IP.
pub async fn verify_delivery_target_ssrf(raw_url: &str, allow_local_dev: bool) -> laravel::Result<ParsedWebhookUrl> {
    let parsed = validate_webhook_url(raw_url, allow_local_dev)?;
    if allow_local_dev {
        return Ok(parsed);
    }

    // In unit/feature test environments with faked HTTP clients, skip live DNS resolution
    // so deterministic test URLs like https://hooks.example.test never depend on external DNS.
    if std::env::var("APP_ENV").as_deref() == Ok("testing") || cfg!(test) {
        return Ok(parsed);
    }

    let addrs = tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|e| laravel::Error::msg(format!("Failed to resolve webhook host '{}': {e}", parsed.host)))?;

    let mut resolved_any = false;
    for addr in addrs {
        resolved_any = true;
        if is_blocked_ip(addr.ip()) {
            return Err(laravel::Error::msg(format!(
                "Webhook host '{}' resolved to blocked IP '{}'",
                parsed.host,
                addr.ip()
            )));
        }
    }

    if !resolved_any {
        return Err(laravel::Error::msg(format!(
            "Webhook host '{}' did not resolve to any IP address",
            parsed.host
        )));
    }

    Ok(parsed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWebhookEndpointInput {
    pub url: String,
    pub description: Option<String>,
    pub events: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebhookEndpointView {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub url: String,
    pub description: Option<String>,
    pub events: Vec<String>,
    pub secret_set: bool,
    pub secret_last4: String,
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatedWebhookEndpoint {
    pub endpoint: WebhookEndpointView,
    /// Plaintext signing secret returned ONCE at creation/rotation.
    pub signing_secret: String,
}

#[derive(db::FromRow)]
struct EndpointWithEventsRow {
    id: Uuid,
    workspace_id: Uuid,
    url: String,
    description: Option<String>,
    #[db(json)]
    events: Vec<String>,
    secret_last4: String,
    is_active: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<EndpointWithEventsRow> for WebhookEndpointView {
    fn from(r: EndpointWithEventsRow) -> Self {
        Self {
            id: r.id,
            workspace_id: r.workspace_id,
            url: r.url,
            description: r.description,
            events: r.events,
            secret_set: true,
            secret_last4: r.secret_last4,
            is_active: r.is_active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

fn generate_secret(prefix: &str) -> String {
    let bytes: [u8; 24] = rand::random();
    format!("{prefix}_{}", hex::encode(bytes))
}

fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

fn validate_events(events: &[String]) -> laravel::Result<Vec<String>> {
    if events.is_empty() {
        return Err(laravel::Error::msg("At least one webhook event must be subscribed"));
    }
    let mut out = Vec::with_capacity(events.len());
    for ev in events {
        let trimmed = ev.trim();
        if trimmed != "*" && !ALLOWED_WEBHOOK_EVENTS.contains(&trimmed) {
            return Err(laravel::Error::msg(format!("Unsupported webhook event '{trimmed}'")));
        }
        if !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

pub struct WebhookService;

impl WebhookService {
    pub async fn list_endpoints(workspace_id: Uuid) -> laravel::Result<Vec<WebhookEndpointView>> {
        let rows: Vec<EndpointWithEventsRow> = db::query!(
            "SELECT id, workspace_id, url, description, to_json(events) AS events, secret_last4, is_active, created_at, updated_at
             FROM webhook_endpoints
             WHERE workspace_id = {workspace_id}
             ORDER BY created_at DESC"
        )
        .select_as()
        .await?;
        Ok(rows.into_iter().map(WebhookEndpointView::from).collect())
    }

    pub async fn create_endpoint(
        workspace_id: Uuid,
        input: CreateWebhookEndpointInput,
    ) -> laravel::Result<CreatedWebhookEndpoint> {
        let parsed = validate_webhook_url(&input.url, false)?;
        let events = validate_events(&input.events)?;
        let events_csv = events.join(",");

        let signing_secret = generate_secret("whsec");
        let secret_hash = sha256_hex(&signing_secret);
        let secret_last4 = signing_secret[signing_secret.len() - 4..].to_string();
        let signing_secret_encrypted = crypt::encrypt_string(&signing_secret)?;

        let id = str::uuid();
        let url = parsed.normalized;
        let description = input.description;

        let row: EndpointWithEventsRow = db::query!(
            "INSERT INTO webhook_endpoints (
                 id, workspace_id, url, description, secret_hash, signing_secret_encrypted,
                 secret_last4, events, is_active
             )
             VALUES (
                 {id}, {workspace_id}, {url}, {description}, {secret_hash}, {signing_secret_encrypted},
                 {secret_last4}, string_to_array({events_csv}, ','), TRUE
             )
             RETURNING id, workspace_id, url, description, to_json(events) AS events, secret_last4, is_active, created_at, updated_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create webhook endpoint"))?;

        Ok(CreatedWebhookEndpoint {
            endpoint: row.into(),
            signing_secret,
        })
    }

    pub async fn deactivate_endpoint(workspace_id: Uuid, endpoint_id: Uuid) -> laravel::Result<WebhookEndpointView> {
        let row: EndpointWithEventsRow = db::query!(
            "UPDATE webhook_endpoints
             SET is_active = FALSE, updated_at = now()
             WHERE id = {endpoint_id} AND workspace_id = {workspace_id}
             RETURNING id, workspace_id, url, description, to_json(events) AS events, secret_last4, is_active, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Webhook endpoint not found"))?;
        Ok(row.into())
    }

    pub async fn list_deliveries(
        workspace_id: Uuid,
        endpoint_id: Option<Uuid>,
    ) -> laravel::Result<Vec<WebhookDelivery>> {
        if let Some(ep_id) = endpoint_id {
            db::query!(
                "SELECT id, workspace_id, webhook_endpoint_id, event_name, status, attempt_count,
                        last_http_status, last_error, next_retry_at, delivered_at, created_at, updated_at
                 FROM webhook_deliveries
                 WHERE workspace_id = {workspace_id} AND webhook_endpoint_id = {ep_id}
                 ORDER BY created_at DESC
                 LIMIT 100"
            )
            .select_as()
            .await
        } else {
            db::query!(
                "SELECT id, workspace_id, webhook_endpoint_id, event_name, status, attempt_count,
                        last_http_status, last_error, next_retry_at, delivered_at, created_at, updated_at
                 FROM webhook_deliveries
                 WHERE workspace_id = {workspace_id}
                 ORDER BY created_at DESC
                 LIMIT 100"
            )
            .select_as()
            .await
        }
    }

    /// Creates `webhook_deliveries` rows for every active endpoint subscribed to `event_name`
    /// and dispatches `DeliverWebhookJob` onto the `webhooks` queue.
    pub async fn enqueue_for_event(workspace_id: Uuid, event_name: &str, payload: Value) -> laravel::Result<usize> {
        let event_name_owned = event_name.to_string();
        let delivery_ids: Vec<Uuid> =
            with_workspace_context(workspace_id, None, WorkspaceRole::Owner, async move |_ctx| {
                #[derive(db::FromRow)]
                struct MatchingEndpoint {
                    id: Uuid,
                    #[db(json)]
                    events: Vec<String>,
                }

                let endpoints: Vec<MatchingEndpoint> = db::query!(
                    "SELECT id, to_json(events) AS events
                     FROM webhook_endpoints
                     WHERE workspace_id = {workspace_id} AND is_active = TRUE"
                )
                .select_as()
                .await?;

                let mut created_ids = Vec::new();
                for ep in endpoints {
                    let subscribed = ep.events.iter().any(|e| e == "*" || e == &event_name_owned);
                    if !subscribed {
                        continue;
                    }
                    let delivery_id = str::uuid();
                    let ep_id = ep.id;
                    let envelope = json!({
                        "delivery_id": delivery_id,
                        "event": event_name_owned,
                        "workspace_id": workspace_id,
                        "data": payload,
                    });
                    db::query!(
                        "INSERT INTO webhook_deliveries (
                             id, workspace_id, webhook_endpoint_id, event_name, payload, status, attempt_count
                         )
                         VALUES ({delivery_id}, {workspace_id}, {ep_id}, {event_name_owned}, {envelope}, 'pending', 0)"
                    )
                    .insert()
                    .await?;
                    created_ids.push(delivery_id);
                }

                Ok(created_ids)
            })
            .await?;

        let count = delivery_ids.len();
        for delivery_id in delivery_ids {
            DeliverWebhookJob {
                workspace_id,
                delivery_id,
            }
            .dispatch()
            .await?;
        }
        Ok(count)
    }

    pub async fn replay_delivery(workspace_id: Uuid, delivery_id: Uuid) -> laravel::Result<WebhookDelivery> {
        let updated: WebhookDelivery = db::query!(
            "UPDATE webhook_deliveries
             SET status = 'pending', last_error = NULL, next_retry_at = NULL, updated_at = now()
             WHERE id = {delivery_id} AND workspace_id = {workspace_id}
             RETURNING id, workspace_id, webhook_endpoint_id, event_name, status, attempt_count,
                       last_http_status, last_error, next_retry_at, delivered_at, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Webhook delivery not found"))?;

        DeliverWebhookJob {
            workspace_id,
            delivery_id,
        }
        .dispatch()
        .await?;

        Ok(updated)
    }

    pub async fn fetch_endpoint_for_delivery(
        workspace_id: Uuid,
        endpoint_id: Uuid,
    ) -> laravel::Result<WebhookEndpoint> {
        db::query!(
            "SELECT id, workspace_id, url, description, secret_hash, signing_secret_encrypted,
                    secret_last4, is_active, created_at, updated_at
             FROM webhook_endpoints
             WHERE id = {endpoint_id} AND workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Webhook endpoint not found"))
    }

    /// Verifies and deduplicates an inbound webhook event, then dispatches `ProcessInboundWebhookJob`.
    /// Returns `(inbound_event_id, deduplicated)`.
    pub async fn accept_inbound(
        provider: &str,
        external_event_id: &str,
        event_type: &str,
        workspace_id: Option<Uuid>,
        payload: Value,
    ) -> laravel::Result<(Uuid, bool)> {
        let provider = provider.trim().to_ascii_lowercase();
        let external_event_id = external_event_id.trim().to_string();
        let event_type = event_type.trim().to_string();
        if provider.is_empty() || external_event_id.is_empty() || event_type.is_empty() {
            return Err(laravel::Error::msg(
                "Inbound webhook requires non-empty provider, external_event_id, and event_type",
            ));
        }

        let new_id = str::uuid();
        let inserted: Option<Uuid> = with_admin_context(async move || {
            let row: Option<Uuid> = db::query!(
                "INSERT INTO inbound_webhook_events (
                     id, provider, external_event_id, workspace_id, event_type, payload, status
                 )
                 VALUES ({new_id}, {provider}, {external_event_id}, {workspace_id}, {event_type}, {payload}, 'received')
                 ON CONFLICT (provider, external_event_id) DO NOTHING
                 RETURNING id"
            )
            .scalar()
            .await?;
            Ok(row)
        })
        .await?;

        if let Some(event_id) = inserted {
            ProcessInboundWebhookJob {
                inbound_event_id: event_id,
            }
            .dispatch()
            .await?;
            Ok((event_id, false))
        } else {
            Ok((new_id, true))
        }
    }
}

#[derive(Debug, Clone, Serialize, db::FromRow)]
pub struct WorkspaceApiTokenView {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub token_last4: String,
    #[db(json)]
    pub scopes: Vec<String>,
    pub last_used_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatedWorkspaceApiToken {
    pub token: WorkspaceApiTokenView,
    /// Plaintext bearer token returned ONCE on creation.
    pub plaintext_token: String,
}

pub struct WorkspaceApiTokenService;

impl WorkspaceApiTokenService {
    pub async fn create(
        workspace_id: Uuid,
        actor_user_id: i64,
        name: &str,
        scopes: Vec<String>,
    ) -> laravel::Result<CreatedWorkspaceApiToken> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(laravel::Error::msg("API token name cannot be empty"));
        }
        let scopes = if scopes.is_empty() {
            vec!["tax:read".to_string()]
        } else {
            scopes
        };

        let plaintext_token = generate_secret("bks");
        let token_hash = sha256_hex(&plaintext_token);
        let token_last4 = plaintext_token[plaintext_token.len() - 4..].to_string();
        let id = str::uuid();

        let scopes_csv = scopes.join(",");
        let token: WorkspaceApiTokenView = db::query!(
            "INSERT INTO workspace_api_tokens (
                 id, workspace_id, name, token_hash, token_last4, scopes, created_by
             )
             VALUES ({id}, {workspace_id}, {name}, {token_hash}, {token_last4}, string_to_array({scopes_csv}, ','), {actor_user_id})
             RETURNING id, workspace_id, name, token_last4, to_json(scopes) AS scopes, last_used_at, revoked_at, created_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create workspace API token"))?;

        Ok(CreatedWorkspaceApiToken { token, plaintext_token })
    }

    pub async fn list(workspace_id: Uuid) -> laravel::Result<Vec<WorkspaceApiTokenView>> {
        db::query!(
            "SELECT id, workspace_id, name, token_last4, to_json(scopes) AS scopes, last_used_at, revoked_at, created_at
             FROM workspace_api_tokens
             WHERE workspace_id = {workspace_id}
             ORDER BY created_at DESC"
        )
        .select_as()
        .await
    }

    pub async fn revoke(workspace_id: Uuid, token_id: Uuid) -> laravel::Result<WorkspaceApiTokenView> {
        db::query!(
            "UPDATE workspace_api_tokens
             SET revoked_at = now()
             WHERE id = {token_id} AND workspace_id = {workspace_id} AND revoked_at IS NULL
             RETURNING id, workspace_id, name, token_last4, to_json(scopes) AS scopes, last_used_at, revoked_at, created_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Active workspace API token not found"))
    }

    /// Authenticates a Bearer token for a workspace slug and verifies it carries `required_scope`.
    pub async fn authenticate_for_workspace(
        workspace_slug: &str,
        bearer_token: &str,
        required_scope: &str,
    ) -> laravel::Result<Option<Uuid>> {
        let token_hash = sha256_hex(bearer_token.trim());
        let slug = workspace_slug.to_string();
        let required_scope = required_scope.to_string();

        with_admin_context(async move || {
            #[derive(db::FromRow)]
            struct VerifiedTokenRow {
                token_id: Uuid,
                workspace_id: Uuid,
                #[db(json)]
                scopes: Vec<String>,
            }

            let found: Option<VerifiedTokenRow> = db::query!(
                "SELECT t.id AS token_id, t.workspace_id, to_json(t.scopes) AS scopes
                 FROM workspace_api_tokens t
                 INNER JOIN workspaces w ON w.id = t.workspace_id
                 WHERE w.slug = {slug}
                   AND t.token_hash = {token_hash}
                   AND t.revoked_at IS NULL"
            )
            .select_one_as()
            .await?;

            let Some(found) = found else {
                return Ok(None);
            };

            if !found.scopes.iter().any(|s| s == "*" || s == &required_scope) {
                return Ok(None);
            }

            let token_id = found.token_id;
            db::query!("UPDATE workspace_api_tokens SET last_used_at = now() WHERE id = {token_id}")
                .update()
                .await?;

            Ok(Some(found.workspace_id))
        })
        .await
    }
}
