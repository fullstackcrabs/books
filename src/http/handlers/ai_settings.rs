use laravel::auth::{Auth, Authorizable};
use laravel::db::{self, Json as DbJson};
use laravel::http::{Json, Request};
use laravel::rate_limit::{self, Limit};
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::workspaces::current_workspace;
use crate::models::{
    AiCapability, AiCapabilityDefault, AiConnection, AiModel, AiProviderKind, User, WorkspacePolicy, WorkspaceRole,
};
use crate::tenancy::with_workspace_context;

/// The workspace owner or admin managing AI settings for the current request.
#[derive(Clone, Copy)]
pub struct AiAdmin {
    pub ws_id: Uuid,
    pub user_id: i64,
    pub role: WorkspaceRole,
}

impl AiAdmin {
    pub async fn from_request(auth: &Auth<User>, request: &Request) -> laravel::Result<Self> {
        let Some(user) = auth.user().await? else {
            laravel::abort!(401, "Authentication required");
        };
        let current = current_workspace(request)?;
        user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
            .await?;
        Ok(Self {
            ws_id: current.workspace.id,
            user_id: user.id as i64,
            role: current.role,
        })
    }

    /// Connection tests and verifications call the provider on the workspace's key, so they are
    /// throttled per user and per workspace even when no monthly cap is set.
    pub async fn throttle_provider_calls(&self) -> laravel::Result<()> {
        rate_limit::attempt(&format!("ai-checks:user:{}", self.user_id), Limit::per_minute(10)).await??;
        rate_limit::attempt(&format!("ai-checks:workspace:{}", self.ws_id), Limit::per_hour(60)).await??;
        Ok(())
    }

    pub async fn run<T, F, Fut>(self, f: F) -> laravel::Result<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = laravel::Result<T>>,
    {
        with_workspace_context(self.ws_id, Some(self.user_id), self.role, async move |_ctx| f().await).await
    }
}

pub fn parse_json<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    let raw: Value = request.json()?;
    match serde_json::from_value(raw) {
        Ok(v) => Ok(v),
        Err(e) => laravel::abort!(422, "Invalid request payload: {e}"),
    }
}

#[derive(db::FromRow)]
struct BudgetRow {
    budget_usd: Option<String>,
    request_cap: Option<i32>,
}

/// Everything the Settings → AI tab renders. Keys are never included: connections carry only their mask.
pub async fn settings_payload(ws_id: Uuid) -> laravel::Result<Value> {
    let connections: Vec<AiConnection> = db::query!(
        "SELECT * FROM ai_connections
         WHERE workspace_id = {ws_id} AND revoked_at IS NULL
         ORDER BY created_at, id"
    )
    .select_as()
    .await?;
    let models: Vec<AiModel> = db::query!(
        "SELECT m.* FROM ai_models m
         INNER JOIN ai_connections c ON c.id = m.connection_id AND c.revoked_at IS NULL
         WHERE m.workspace_id = {ws_id}
         ORDER BY m.created_at, m.id"
    )
    .select_as()
    .await?;
    let defaults: Vec<AiCapabilityDefault> =
        db::query!("SELECT * FROM ai_capability_defaults WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;
    let budget: Option<BudgetRow> = db::query!(
        "SELECT ai_monthly_budget_usd::text AS budget_usd, ai_monthly_request_cap AS request_cap
         FROM workspaces WHERE id = {ws_id}"
    )
    .select_one_as()
    .await?;
    let budget = budget.unwrap_or(BudgetRow {
        budget_usd: None,
        request_cap: None,
    });

    let defaults: serde_json::Map<String, Value> = AiCapability::ALL
        .iter()
        .map(|capability| {
            let ids: Vec<Uuid> = defaults
                .iter()
                .find(|row| row.capability == capability.as_str())
                .map(|row| {
                    row.model_ids
                        .0
                        .iter()
                        .copied()
                        .filter(|id| models.iter().any(|m| m.id == *id && m.declares(*capability)))
                        .collect()
                })
                .unwrap_or_default();
            (capability.as_str().to_string(), json!(ids))
        })
        .collect();

    Ok(json!({
        "connections": connections,
        "models": models,
        "defaults": defaults,
        "budget": {
            "monthly_budget_usd": budget.budget_usd,
            "monthly_request_cap": budget.request_cap,
        },
        "provider_kinds": AiProviderKind::ALL
            .iter()
            .filter(|kind| **kind != AiProviderKind::Classifier)
            .map(|kind| json!({
                "kind": kind.as_str(),
                "requires_base_url": kind.requires_base_url(),
                "default_base_url": kind.default_base_url(),
            }))
            .collect::<Vec<_>>(),
        "capabilities": AiCapability::ALL.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
    }))
}

pub async fn show(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let payload = admin.run(async move || settings_payload(admin.ws_id).await).await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
struct UpdateBudgetPayload {
    monthly_budget_usd: Option<String>,
    monthly_request_cap: Option<i32>,
}

/// Replaces the workspace's monthly AI limits; `null` removes a limit.
pub async fn update(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let payload: UpdateBudgetPayload = parse_json(&request)?;

    let budget = match payload.monthly_budget_usd.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => match raw.parse::<f64>() {
            Ok(value) if (0.0..10_000_000_000.0).contains(&value) => Some(raw.to_string()),
            _ => laravel::abort!(422, "Monthly budget must be a non-negative amount in USD."),
        },
    };
    if payload.monthly_request_cap.is_some_and(|cap| cap < 0) {
        laravel::abort!(422, "Monthly request cap must be zero or more.");
    }
    let cap = payload.monthly_request_cap;
    let ws_id = admin.ws_id;

    let payload = admin
        .run(async move || {
            db::query!(
                "UPDATE workspaces
                 SET ai_monthly_budget_usd = round({budget}::numeric, 2),
                     ai_monthly_request_cap = {cap},
                     updated_at = now()
                 WHERE id = {ws_id}"
            )
            .update()
            .await?;
            settings_payload(ws_id).await
        })
        .await?;
    Ok(Json(payload))
}

/// Keeps only the models that exist in this workspace, are enabled, and declare `capability`.
pub async fn declared_model_ids(
    ws_id: Uuid,
    capability: AiCapability,
    requested: &[Uuid],
) -> laravel::Result<Result<Vec<Uuid>, Uuid>> {
    let models: Vec<AiModel> = db::query!(
        "SELECT m.* FROM ai_models m
         INNER JOIN ai_connections c ON c.id = m.connection_id AND c.revoked_at IS NULL
         WHERE m.workspace_id = {ws_id}"
    )
    .select_as()
    .await?;
    let mut ids: Vec<Uuid> = Vec::new();
    for id in requested {
        let usable = models
            .iter()
            .any(|m| m.id == *id && m.enabled && m.declares(capability));
        if !usable {
            return Ok(Err(*id));
        }
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    Ok(Ok(ids))
}

pub fn capability_list(raw: &[String]) -> laravel::Result<DbJson<Vec<String>>> {
    let mut capabilities: Vec<String> = Vec::new();
    for value in raw {
        let Some(capability) = AiCapability::parse(value) else {
            laravel::abort!(422, "Unknown capability: {value}");
        };
        let name = capability.as_str().to_string();
        if !capabilities.contains(&name) {
            capabilities.push(name);
        }
    }
    Ok(DbJson(capabilities))
}
