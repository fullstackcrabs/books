use std::collections::BTreeMap;

use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::numeric::Decimal;
use laravel::prelude::{Params, Query};
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props};
use crate::http::json::parse_json;
use crate::ingestion::IngestionActor;
use crate::models::{
    Account, Party, Proposal, ProposalEffectApplication, ProposalEvent, ProposalPayloadVersion, User, WorkspacePolicy,
};
use crate::proposals::{ApprovalRequestInput, ProposalService};
use crate::tenancy::with_workspace_context;

#[laravel::query]
pub struct ProposalListQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct WorkspaceProposalParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct ApproveProposalPayload {
    pub payload_version_id: Uuid,
    pub payload_sha256: String,
    pub base_state_sha256: String,
    pub nonce: Uuid,
    pub selected_proposal_item_ids: Vec<Uuid>,
    pub idempotency_key: String,
}

#[derive(Serialize, db::FromRow)]
struct ProposalItemSummaryRow {
    proposal_id: Uuid,
    item_count: i64,
    open_item_count: i64,
    applied_count: i64,
    skipped_already_applied_count: i64,
    validation_failed_count: i64,
    stale_count: i64,
    not_selected_count: i64,
    failed_internal_count: i64,
    action_families: String,
}

#[derive(Serialize, db::FromRow)]
struct ProposalDetailItemRow {
    proposal_item_id: Uuid,
    payload_version_id: Uuid,
    ingestion_item_id: Uuid,
    action_family: String,
    effect: Value,
    base_entity_refs: Value,
    open_status: Option<String>,
    outcome_status: Option<String>,
    outcome_reason: Option<String>,
    envelope_id: Uuid,
    row_index: i32,
    transaction_date: Date,
    description: String,
    description_normalized: String,
    payee_name: Option<String>,
    amount: Decimal,
    currency_code: String,
    direction: String,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
    item_version: i32,
    envelope_source_channel: String,
    envelope_target_kind: String,
    envelope_filename: Option<String>,
    envelope_financial_account_id: Option<Uuid>,
    envelope_version: i32,
    assigned_account_id: Option<Uuid>,
    assigned_party_id: Option<Uuid>,
    assignment_tags: Option<Value>,
    assignment_version: Option<i32>,
}

#[derive(Serialize, db::FromRow)]
struct ActorSummaryRow {
    id: i64,
    name: String,
    email: String,
}

pub async fn approval_center_page(auth: Auth<User>, inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let (workspace, realtime) = shared_workspace_props(&current);

    Ok(inertia
        .render(
            "Review/Approvals",
            props! {
                workspace => workspace,
                realtime => realtime,
                can_approve => current.role.can_post_journals(),
            },
        )
        .into_response())
}

pub async fn index(
    auth: Auth<User>,
    Query(query): Query<ProposalListQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let (proposals, summaries) = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let proposals: Vec<Proposal> = db::query!(
            "SELECT * FROM proposals
             WHERE workspace_id = {ws_id}
             ORDER BY CASE status
                 WHEN 'pending_review' THEN 0
                 WHEN 'applying' THEN 1
                 WHEN 'approved' THEN 2
                 WHEN 'partially_applied' THEN 3
                 WHEN 'failed' THEN 4
                 WHEN 'stale' THEN 5
                 WHEN 'expired' THEN 6
                 ELSE 7
             END, created_at DESC, id DESC
             LIMIT {limit}"
        )
        .select_as()
        .await?;
        let summaries: Vec<ProposalItemSummaryRow> = db::query!(
            "WITH visible_proposals AS (
                 SELECT id, active_payload_version_id
                 FROM proposals
                 WHERE workspace_id = {ws_id}
                 ORDER BY CASE status
                     WHEN 'pending_review' THEN 0
                     WHEN 'applying' THEN 1
                     WHEN 'approved' THEN 2
                     WHEN 'partially_applied' THEN 3
                     WHEN 'failed' THEN 4
                     WHEN 'stale' THEN 5
                     WHEN 'expired' THEN 6
                     ELSE 7
                 END, created_at DESC, id DESC
                 LIMIT {limit}
             )
             SELECT pi.proposal_id,
                    COUNT(*) AS item_count,
                    COUNT(*) FILTER (WHERE pi.open_status IS NOT NULL) AS open_item_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'applied') AS applied_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'skipped_already_applied') AS skipped_already_applied_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'validation_failed') AS validation_failed_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'stale') AS stale_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'not_selected') AS not_selected_count,
                    COUNT(*) FILTER (WHERE pi.outcome_status = 'failed_internal') AS failed_internal_count,
                    COALESCE(STRING_AGG(DISTINCT pi.action_family, ',' ORDER BY pi.action_family), '') AS action_families
             FROM proposal_items pi
             JOIN visible_proposals vp
               ON vp.id = pi.proposal_id
              AND vp.active_payload_version_id = pi.payload_version_id
             WHERE pi.workspace_id = {ws_id}
             GROUP BY pi.proposal_id"
        )
        .select_as()
        .await?;
        Ok((proposals, summaries))
    })
    .await?;

    Ok(Json(json!({
        "proposals": proposals,
        "item_summaries": summaries,
        "read_window": {
            "limit": limit,
            "truth": "Newest proposals up to the requested limit; use the detail endpoint for authoritative per-item state."
        }
    })))
}

pub async fn show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceProposalParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let proposal_id = params.id;
    let result = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let proposal: Option<Proposal> = db::query!(
            "SELECT * FROM proposals
             WHERE workspace_id = {ws_id} AND id = {proposal_id}"
        )
        .select_one_as()
        .await?;
        let Some(proposal) = proposal else {
            return Ok(None);
        };
        let payload_version_id = proposal.active_payload_version_id;
        let payload_version: Option<ProposalPayloadVersion> = db::query!(
            "SELECT * FROM proposal_payload_versions
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND id = {payload_version_id}"
        )
        .select_one_as()
        .await?;
        let items: Vec<ProposalDetailItemRow> = db::query!(
            "SELECT pi.id AS proposal_item_id,
                    pi.payload_version_id,
                    pi.ingestion_item_id,
                    pi.action_family,
                    pi.effect,
                    pi.base_entity_refs,
                    pi.open_status,
                    pi.outcome_status,
                    pi.outcome_reason,
                    i.envelope_id,
                    i.row_index,
                    i.transaction_date,
                    i.description,
                    i.description_normalized,
                    i.payee_name,
                    i.amount,
                    i.currency_code,
                    i.direction,
                    i.ingestion_state,
                    i.review_state,
                    i.commit_state,
                    i.version AS item_version,
                    e.source_channel AS envelope_source_channel,
                    e.target_kind AS envelope_target_kind,
                    e.filename AS envelope_filename,
                    e.financial_account_id AS envelope_financial_account_id,
                    e.envelope_version,
                    sa.assigned_account_id,
                    sa.assigned_party_id,
                    sa.tags AS assignment_tags,
                    sa.assignment_version
             FROM proposal_items pi
             INNER JOIN ingestion_items i
               ON i.workspace_id = pi.workspace_id AND i.id = pi.ingestion_item_id
             INNER JOIN ingestion_envelopes e
               ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
             LEFT JOIN ingestion_item_staging_assignments sa
               ON sa.workspace_id = i.workspace_id AND sa.item_id = i.id
             WHERE pi.workspace_id = {ws_id}
               AND pi.proposal_id = {proposal_id}
               AND pi.payload_version_id = {payload_version_id}
             ORDER BY i.row_index ASC, pi.action_family ASC, pi.id ASC"
        )
        .select_as()
        .await?;
        let events: Vec<ProposalEvent> = db::query!(
            "SELECT * FROM proposal_events
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 500"
        )
        .select_as()
        .await?;
        let applications: Vec<ProposalEffectApplication> = db::query!(
            "SELECT * FROM proposal_effect_applications
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 1000"
        )
        .select_as()
        .await?;
        let accounts: Vec<Account> = db::query!(
            "SELECT * FROM accounts
             WHERE workspace_id = {ws_id}
             ORDER BY account_number ASC, id ASC"
        )
        .select_as()
        .await?;
        let parties: Vec<Party> = db::query!(
            "SELECT * FROM parties
             WHERE workspace_id = {ws_id}
             ORDER BY name ASC, id ASC"
        )
        .select_as()
        .await?;
        let actors: Vec<ActorSummaryRow> = db::query!(
            "SELECT u.id, u.name, u.email
             FROM users u
             INNER JOIN workspace_members wm
               ON wm.workspace_id = {ws_id} AND wm.user_id = u.id
             ORDER BY u.name ASC, u.id ASC"
        )
        .select_as()
        .await?;
        Ok(Some((
            proposal,
            payload_version,
            items,
            events,
            applications,
            accounts,
            parties,
            actors,
        )))
    })
    .await?;

    let Some((proposal, payload_version, items, events, applications, accounts, parties, actors)) = result else {
        laravel::abort!(404, "Proposal not found");
    };
    let base_states = payload_version
        .as_ref()
        .and_then(|version| parse_base_state_items(&version.canonical_base_state_json));
    let items = items
        .into_iter()
        .map(|row| {
            let base_state = base_states
                .as_ref()
                .and_then(|states| states.get(&row.ingestion_item_id.to_string()).cloned())
                .unwrap_or(Value::Null);
            let mut value = serde_json::to_value(row)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("base_state".into(), base_state);
            }
            Ok::<Value, laravel::Error>(value)
        })
        .collect::<laravel::Result<Vec<_>>>()?;
    let payload_version = payload_version.map(|version| {
        json!({
            "id": version.id,
            "proposal_id": version.proposal_id,
            "version_number": version.version_number,
            "schema_version": version.schema_version,
            "payload_sha256": version.payload_sha256,
            "base_state_sha256": version.base_state_sha256,
            "actor_type": version.actor_type,
            "actor_user_id": version.actor_user_id,
            "correlation_id": version.correlation_id,
            "sealed_at": version.sealed_at,
            "created_at": version.created_at,
        })
    });

    Ok(Json(json!({
        "proposal": proposal,
        "payload_version": payload_version,
        "items": items,
        "events": events,
        "applications": applications,
        "accounts": accounts,
        "parties": parties,
        "actors": actors,
    })))
}

pub async fn approve(
    auth: Auth<User>,
    Params(params): Params<WorkspaceProposalParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::post_journals, &current.workspace)
        .await?;
    let payload: ApproveProposalPayload = parse_json(&request)?;
    validate_approval_payload(&payload)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let proposal_id = params.id;
    let input = ApprovalRequestInput {
        workspace_id: ws_id,
        proposal_id,
        payload_version_id: payload.payload_version_id,
        payload_sha256: payload.payload_sha256,
        base_state_sha256: payload.base_state_sha256,
        nonce: payload.nonce,
        selected_proposal_item_ids: payload.selected_proposal_item_ids,
        idempotency_key: payload.idempotency_key,
    };

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let correlation_id = str::uuid();
        ProposalService::approve(ws_id, input, IngestionActor::user(actor_id, correlation_id)).await
    })
    .await;

    match result {
        Ok(outcome) => Ok(Json(json!({ "outcome": approval_outcome_json(&outcome) })).into_response()),
        Err(err) => approval_error_response(err),
    }
}

fn parse_base_state_items(canonical_base_state_json: &str) -> Option<BTreeMap<String, Value>> {
    let parsed: Value = serde_json::from_str(canonical_base_state_json).ok()?;
    Some(
        parsed
            .get("items")?
            .as_array()?
            .iter()
            .filter_map(|item| {
                item.get("ingestion_item_id")
                    .and_then(Value::as_str)
                    .map(|id| (id.to_string(), item.clone()))
            })
            .collect(),
    )
}

fn approval_outcome_json(outcome: &crate::proposals::ApprovalOutcome) -> Value {
    json!({
        "proposal_id": outcome.proposal_id,
        "payload_version_id": outcome.payload_version_id,
        "status": outcome.status,
        "mode": outcome.mode,
        "apply_token": outcome.apply_token,
        "selected_count": outcome.selected_count,
        "applied_count": outcome.applied_count,
        "skipped_already_applied_count": outcome.skipped_already_applied_count,
        "validation_failed_count": outcome.validation_failed_count,
        "stale_count": outcome.stale_count,
        "not_selected_count": outcome.not_selected_count,
        "idempotent_replay": outcome.idempotent_replay,
    })
}

fn validate_approval_payload(payload: &ApproveProposalPayload) -> laravel::Result<()> {
    if payload.selected_proposal_item_ids.is_empty() {
        laravel::abort!(
            422,
            "selected_proposal_item_ids requires at least one selected proposal item"
        );
    }
    if payload.selected_proposal_item_ids.len() > 1_000 {
        laravel::abort!(422, "selected_proposal_item_ids exceeds maximum 1000 selected items");
    }
    for (field, value) in [
        ("payload_sha256", payload.payload_sha256.as_str()),
        ("base_state_sha256", payload.base_state_sha256.as_str()),
    ] {
        if value.len() != 64 || !value.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, 'a'..='f')) {
            laravel::abort!(
                422,
                "{field} must be the exact lowercase SHA-256 hex digest returned by the proposal detail API"
            );
        }
    }
    if payload.idempotency_key.trim().is_empty() || payload.idempotency_key.len() > 256 {
        laravel::abort!(422, "idempotency_key must be 1 to 256 bytes");
    }
    Ok(())
}

fn approval_error_response(err: laravel::Error) -> laravel::Result<Response> {
    let message = err.to_string();
    let mapped = if message.contains("proposal_approval_forbidden") {
        Some((StatusCode::FORBIDDEN, "proposal_approval_forbidden"))
    } else if message.contains("proposal_idempotency_conflict") {
        Some((StatusCode::CONFLICT, "proposal_idempotency_conflict"))
    } else if message.contains("proposal_stale_base_state") {
        Some((StatusCode::CONFLICT, "proposal_stale_base_state"))
    } else if message.contains("proposal_stale_hash") {
        Some((StatusCode::CONFLICT, "proposal_stale_hash"))
    } else if message.contains("proposal_nonce_mismatch") {
        Some((StatusCode::CONFLICT, "proposal_nonce_mismatch"))
    } else if message.contains("proposal_expired") {
        Some((StatusCode::CONFLICT, "proposal_expired"))
    } else if message.contains("proposal_invalid_status") {
        Some((StatusCode::CONFLICT, "proposal_invalid_status"))
    } else if message.contains("approval requires") || message.contains("approval exceeds") {
        Some((StatusCode::UNPROCESSABLE_ENTITY, "approval_validation_failed"))
    } else if message.contains("proposal not found") {
        Some((StatusCode::NOT_FOUND, "proposal_not_found"))
    } else {
        None
    };

    let Some((status, code)) = mapped else {
        return Err(err);
    };
    Ok((status, Json(json!({ "code": code, "message": message }))).into_response())
}
