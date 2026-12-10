use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::ingestion::IngestionActor;
use crate::models::{User, WorkspacePolicy};
use crate::rule_feedback::{
    LEARNED_CANDIDATE_THRESHOLD, ManualCorrectionInput, NotThisInput, RejectProposalInput, RuleFeedbackService,
};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceItemParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceFeedbackGroupParam {
    #[allow(dead_code)]
    slug: String,
    group_key: String,
}

#[derive(Serialize, db::FromRow)]
struct ItemFeedbackRow {
    id: Uuid,
    ingestion_item_id: Uuid,
    feedback_kind: String,
    polarity: String,
    action_family: String,
    pattern_description_normalized: String,
    direction: String,
    currency_code: String,
    target_kind: String,
    financial_account_id: Option<Uuid>,
    prior_value: Value,
    new_value: Value,
    prior_source_type: String,
    prior_source: Value,
    feedback_group_key: String,
    target_value_sha256: String,
    reason: Option<String>,
    actor_type: String,
    actor_user_id: i64,
    correlation_id: Uuid,
    feedback_sequence: i64,
    created_at: Timestamp,
}

#[derive(Deserialize)]
pub struct ManualCorrectionPayload {
    pub action_family: String,
    #[serde(default)]
    pub target_account_id: Option<Uuid>,
    #[serde(default)]
    pub target_party_id: Option<Uuid>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct NotThisPayload {
    pub action_family: String,
    #[serde(default)]
    pub target_account_id: Option<Uuid>,
    #[serde(default)]
    pub target_party_id: Option<Uuid>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub proposal_item_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct RejectProposalPayload {
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

pub async fn item_feedback(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let item_id = params.id;
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let exists: bool =
            db::query!("SELECT EXISTS(SELECT 1 FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id})")
                .scalar()
                .await?
                .unwrap_or(false);
        if !exists {
            return Err(laravel::Error::msg("ingestion item not found"));
        }
        db::query!(
            "SELECT id, ingestion_item_id, feedback_kind, polarity, action_family,
                    pattern_description_normalized, direction, currency_code, target_kind, financial_account_id,
                    prior_value, new_value, prior_source_type, prior_source,
                    feedback_group_key, target_value_sha256, reason,
                    actor_type, actor_user_id, correlation_id, feedback_sequence, created_at
             FROM rule_feedback_events
             WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}
             ORDER BY feedback_sequence ASC"
        )
        .select_as::<ItemFeedbackRow>()
        .await
    })
    .await;
    match result {
        Ok(events) => Ok(Json(json!({"events": events})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

#[derive(Serialize, db::FromRow)]
struct GroupFeedbackRow {
    id: Uuid,
    ingestion_item_id: Uuid,
    polarity: String,
    new_value: Value,
    feedback_sequence: i64,
}

#[derive(Serialize, db::FromRow)]
struct GroupItemReferenceRow {
    id: Uuid,
    row_index: i32,
    description: String,
}

#[derive(db::FromRow)]
struct GroupCandidateRow {
    rule_id: Uuid,
    rule_version_id: Uuid,
    version_number: i64,
    status: String,
    canonical_sha256: String,
    feedback_event_count: i64,
}

pub async fn feedback_group(
    auth: Auth<User>,
    Params(params): Params<WorkspaceFeedbackGroupParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let group_key = params.group_key;
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let events: Vec<GroupFeedbackRow> = db::query!(
            "SELECT DISTINCT ON (ingestion_item_id)
                    id, ingestion_item_id, polarity, new_value, feedback_sequence
             FROM rule_feedback_events
             WHERE workspace_id = {ws_id} AND feedback_group_key = {group_key}
             ORDER BY ingestion_item_id ASC, feedback_sequence DESC"
        )
        .select_as()
        .await?;
        if events.is_empty() {
            return Ok(None);
        }

        let mut latest_by_item: BTreeMap<Uuid, &GroupFeedbackRow> = BTreeMap::new();
        for event in &events {
            latest_by_item.insert(event.ingestion_item_id, event);
        }
        let mut positive_values: BTreeMap<String, Value> = BTreeMap::new();
        let mut positive_item_count = 0usize;
        let mut negative_item_count = 0usize;
        for event in latest_by_item.values() {
            if event.polarity == "positive" {
                positive_item_count += 1;
                if let Ok(key) = crate::proposals::canonical_json(&event.new_value) {
                    positive_values.insert(key, event.new_value.clone());
                }
            } else {
                negative_item_count += 1;
            }
        }
        let mut latest_events = latest_by_item.values().copied().collect::<Vec<_>>();
        latest_events.sort_by(|left, right| {
            right
                .feedback_sequence
                .cmp(&left.feedback_sequence)
                .then_with(|| left.ingestion_item_id.cmp(&right.ingestion_item_id))
        });
        let latest_states = latest_events
            .iter()
            .take(100)
            .map(|event| {
                let item_id = event.ingestion_item_id;
                json!({
                    "ingestion_item_id": item_id,
                    "feedback_event_id": event.id,
                    "polarity": event.polarity,
                    "new_value": event.new_value,
                    "feedback_sequence": event.feedback_sequence,
                })
            })
            .collect::<Vec<_>>();
        let consensus_value = if positive_values.len() == 1 {
            positive_values.values().next().cloned()
        } else {
            None
        };
        let conflict_values = if positive_values.len() > 1 {
            positive_values.values().cloned().collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let candidates: Vec<GroupCandidateRow> = db::query!(
            "SELECT p.rule_id, p.rule_version_id, rv.version_number, br.status, rv.canonical_sha256,
                    COUNT(*)::bigint AS feedback_event_count
             FROM business_rule_feedback_provenance p
             JOIN rule_feedback_events e
               ON e.workspace_id = p.workspace_id AND e.id = p.feedback_event_id
             JOIN business_rule_versions rv
               ON rv.workspace_id = p.workspace_id AND rv.id = p.rule_version_id
             JOIN business_rules br
               ON br.workspace_id = p.workspace_id AND br.id = p.rule_id
             WHERE p.workspace_id = {ws_id} AND e.feedback_group_key = {group_key}
             GROUP BY p.rule_id, p.rule_version_id, rv.version_number, br.status, rv.canonical_sha256
             ORDER BY rv.version_number ASC, p.rule_id ASC
             LIMIT 10"
        )
        .select_as()
        .await?;
        let candidate_links = candidates
            .into_iter()
            .map(|row| {
                json!({
                    "rule_id": row.rule_id,
                    "rule_version_id": row.rule_version_id,
                    "version_number": row.version_number,
                    "status": row.status,
                    "canonical_sha256": row.canonical_sha256,
                    "feedback_event_count": row.feedback_event_count,
                })
            })
            .collect::<Vec<_>>();

        let item_references: Vec<GroupItemReferenceRow> = db::query!(
            "SELECT id, row_index, description
             FROM (
                 SELECT DISTINCT ON (i.id)
                        i.id, i.row_index, i.description, e.feedback_sequence
                 FROM rule_feedback_events e
                 JOIN ingestion_items i
                   ON i.workspace_id = e.workspace_id AND i.id = e.ingestion_item_id
                 WHERE e.workspace_id = {ws_id} AND e.feedback_group_key = {group_key}
                 ORDER BY i.id ASC, e.feedback_sequence DESC
             ) latest_items
             ORDER BY feedback_sequence DESC, id ASC
             LIMIT 100"
        )
        .select_as()
        .await?;

        Ok(Some(json!({
            "feedback_group_key": group_key,
            "threshold": LEARNED_CANDIDATE_THRESHOLD,
            "positive_item_count": positive_item_count,
            "negative_item_count": negative_item_count,
            "consensus_value": consensus_value,
            "conflict_values": conflict_values,
            "latest_states": latest_states,
            "candidate_links": candidate_links,
            "item_references": item_references,
            "item_references_bounded": true,
            "candidate_provenance_is_as_of_creation_snapshot": true,
            "candidate_provenance_note": "Feedback provenance records the immutable evidence chain used when the candidate was created; it is not a live aggregation view.",
        })))
    })
    .await;

    match result {
        Ok(Some(group)) => Ok(Json(group).into_response()),
        Ok(None) => feedback_error_response(laravel::Error::msg("rule feedback group not found")),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn manual_correction(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: ManualCorrectionPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = ManualCorrectionInput {
        workspace_id: ws_id,
        ingestion_item_id: params.id,
        action_family: payload.action_family,
        target_account_id: payload.target_account_id,
        target_party_id: payload.target_party_id,
        tags: payload.tags,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::manual_correction(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn not_this(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: NotThisPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = NotThisInput {
        workspace_id: ws_id,
        ingestion_item_id: params.id,
        action_family: payload.action_family,
        target_account_id: payload.target_account_id,
        target_party_id: payload.target_party_id,
        tags: payload.tags,
        proposal_item_id: payload.proposal_item_id,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::not_this(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn reject_proposal(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::post_journals, &current.workspace)
        .await?;
    let payload: RejectProposalPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = RejectProposalInput {
        workspace_id: ws_id,
        proposal_id: params.id,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::reject_proposal(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

fn feedback_error_response(err: laravel::Error) -> laravel::Result<Response> {
    let message = err.to_string();
    let mapped = if message.contains("rule_feedback_forbidden") {
        Some((StatusCode::FORBIDDEN, "rule_feedback_forbidden"))
    } else if message.contains("rule_feedback_idempotency_conflict") {
        Some((StatusCode::CONFLICT, "rule_feedback_idempotency_conflict"))
    } else if message.contains("approved or applying proposal") || message.contains("proposal_invalid_status") {
        Some((StatusCode::CONFLICT, "rule_feedback_invalid_state"))
    } else if message.contains("not found") {
        Some((StatusCode::NOT_FOUND, "rule_feedback_not_found"))
    } else if message.contains("feedback")
        || message.contains("manual correction")
        || message.contains("not_this")
        || message.contains("normalized ingestion item")
        || message.contains("commit state")
    {
        Some((StatusCode::UNPROCESSABLE_ENTITY, "rule_feedback_validation_failed"))
    } else {
        None
    };

    let Some((status, code)) = mapped else {
        return Err(err);
    };
    Ok((status, Json(json!({ "code": code, "message": message }))).into_response())
}
