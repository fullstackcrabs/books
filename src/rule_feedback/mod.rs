//! Deterministic correction-feedback capture and learned-rule candidate provenance.
//!
//! Positive manual corrections may aggregate into inert `learned` business-rule candidates.
//! Those candidates never evaluate or generate proposals until a user completes the normal
//! draft → pending approval → approved → enabled lifecycle. Negative feedback is durable
//! evidence, and a latest negative event means that item contributes no positive correction
//! evidence. It never silently filters repeat suggestions and never mutates or disables the
//! source rule.

use std::collections::{BTreeMap, BTreeSet};

use laravel::db;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::business_rules::{
    BusinessRuleOutcome, BusinessRuleService, BusinessRuleStatus, LEARNED_FEEDBACK_IDEMPOTENCY_PREFIX,
    NewBusinessRuleInput,
};
use crate::ingestion::{ActorType, IngestionActor};
use crate::models::{IngestionItemStagingAssignment, WorkspaceRole};
use crate::proposals::{ProposalService, canonical_json, lock_assignment_advisory_in_canonical_order};
use crate::rules::{MAX_TAGS_PER_RULE, MAX_TEXT_CHARS, RuleOrigin, normalize_rule_text};

const MAX_FEEDBACK_ITEMS: usize = 1_000;
const MAX_TAGS_PER_CORRECTION: usize = MAX_TAGS_PER_RULE;
const FEEDBACK_GROUP_DOMAIN: &str = "books.rule_feedback.group.v1\0";
const FEEDBACK_VALUE_DOMAIN: &str = "books.rule_feedback.value.v1\0";
const FEEDBACK_PROVENANCE_DOMAIN: &str = "books.rule_feedback.provenance.v1\0";
pub const LEARNED_CANDIDATE_THRESHOLD: usize = 2;

#[derive(Debug, Clone)]
pub struct ManualCorrectionInput {
    pub workspace_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub target_account_id: Option<Uuid>,
    pub target_party_id: Option<Uuid>,
    pub tags: Option<Vec<String>>,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct NotThisInput {
    pub workspace_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub target_account_id: Option<Uuid>,
    pub target_party_id: Option<Uuid>,
    pub tags: Option<Vec<String>>,
    pub proposal_item_id: Option<Uuid>,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct RejectProposalInput {
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackEventOutcome {
    pub id: Uuid,
    pub ingestion_item_id: Uuid,
    pub feedback_kind: String,
    pub polarity: String,
    pub action_family: String,
    pub financial_account_id: Option<Uuid>,
    pub prior_value: Value,
    pub new_value: Value,
    pub prior_source_type: String,
    pub prior_source: Value,
    pub feedback_group_key: String,
    pub target_value_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedRuleCandidateOutcome {
    pub rule_id: Uuid,
    pub version_id: Uuid,
    pub status: String,
    pub canonical_sha256: String,
    pub feedback_event_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedCandidateReference {
    pub rule_id: Uuid,
    pub version_id: Uuid,
    pub status: String,
    pub canonical_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedAggregationSummary {
    pub feedback_group_key: String,
    pub threshold: usize,
    pub positive_item_count: usize,
    pub negative_item_count: usize,
    pub consensus_value: Option<Value>,
    pub conflict_values: Vec<Value>,
    pub candidate: Option<LearnedCandidateReference>,
    pub disposition: String,
    pub disposition_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManualCorrectionOutcome {
    pub feedback: FeedbackEventOutcome,
    pub learned_rule: Option<LearnedRuleCandidateOutcome>,
    pub learned_candidate_disposition: String,
    pub aggregation: LearnedAggregationSummary,
    pub cancelled_proposal_ids: Vec<Uuid>,
    pub commit_state_reset: bool,
    pub commit_readiness_restored: bool,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NegativeFeedbackOutcome {
    pub feedback: FeedbackEventOutcome,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RejectProposalOutcome {
    pub proposal_id: Uuid,
    pub status: String,
    pub feedback: Vec<FeedbackEventOutcome>,
    pub idempotent_replay: bool,
}

#[derive(db::FromRow)]
struct ItemContextRow {
    id: Uuid,
    description_normalized: String,
    direction: String,
    currency_code: String,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
    target_kind: String,
    financial_account_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct OperationRow {
    canonical_request_json: String,
    result_json: Value,
}

#[derive(db::FromRow)]
struct FeedbackEventRow {
    id: Uuid,
    ingestion_item_id: Uuid,
    polarity: String,
    new_value: Value,
}

#[derive(db::FromRow)]
struct ProposalItemEffectRow {
    id: Uuid,
    proposal_id: Uuid,
    ingestion_item_id: Uuid,
    action_family: String,
    effect: Value,
    proposal_status: String,
}

#[derive(db::FromRow)]
struct RuleSourceRow {
    rule_id: Uuid,
    rule_version_id: Uuid,
    proposal_id: Uuid,
    proposal_item_id: Uuid,
    effect: Value,
}

#[derive(db::FromRow)]
struct ProposalSourceRow {
    proposal_id: Uuid,
    proposal_item_id: Uuid,
    actor_type: String,
    effect: Value,
}

#[derive(db::FromRow)]
struct ManualSourceRow {
    id: Uuid,
    new_value: Value,
}

struct InvalidatedProposalEffect {
    proposal_item_id: Uuid,
    effect: Value,
}

pub struct RuleFeedbackService;

impl RuleFeedbackService {
    /// Must run inside `with_workspace_context`. Applies a manual staging correction,
    /// invalidates overlapping unapproved proposals, records append-only feedback, and then
    /// evaluates deterministic learned-candidate aggregation in the same transaction.
    pub async fn manual_correction(
        input: ManualCorrectionInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<ManualCorrectionOutcome> {
        require_feedback_user(actor, role)?;
        validate_reason(input.reason.as_deref())?;
        validate_idempotency_key(&input.idempotency_key)?;
        let action_family = validate_action_family(&input.action_family)?;
        let new_value = correction_value(
            action_family,
            input.target_account_id,
            input.target_party_id,
            input.tags.as_deref(),
        )?;
        let canonical_request = canonical_json(&json!({
            "schema_version": "books.rule_feedback.manual_correction.v1",
            "operation": "manual_correction",
            "ingestion_item_id": input.ingestion_item_id,
            "action_family": action_family,
            "new_value": new_value,
            "reason": input.reason,
        }))?;
        let workspace_id = input.workspace_id;
        let operation = "manual_correction";
        lock_operation(workspace_id, operation, &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, operation, &input.idempotency_key).await? {
            return replay_operation(existing, &canonical_request);
        }

        lock_workspace(workspace_id).await?;
        let (cancelled_proposal_ids, invalidated_effects) = cancel_affected_unapproved_proposals(
            workspace_id,
            input.ingestion_item_id,
            action_family,
            actor,
            input.reason.clone(),
        )
        .await?;
        lock_assignment_advisory_in_canonical_order(workspace_id, &[input.ingestion_item_id]).await?;
        let item = lock_item_context(workspace_id, input.ingestion_item_id).await?;
        validate_manual_item_state(&item)?;
        validate_correction_target(workspace_id, action_family, &new_value).await?;

        let assignment = current_assignment_for_update(workspace_id, input.ingestion_item_id).await?;
        let (prior_value, prior_source_type, prior_source) = if let Some(invalidated) = invalidated_effects.first() {
            let value = proposal_effect_value(action_family, &invalidated.effect)?;
            let (source_type, source) = proposal_value_source(workspace_id, invalidated.proposal_item_id).await?;
            (value, source_type, source)
        } else {
            let value = assignment_value(assignment.as_ref(), action_family)?;
            let (source_type, source) =
                current_value_source(workspace_id, input.ingestion_item_id, action_family, &value).await?;
            (value, source_type, source)
        };

        apply_manual_assignment(
            workspace_id,
            input.ingestion_item_id,
            action_family,
            &new_value,
            assignment.as_ref(),
        )
        .await?;
        let mut commit_state_reset = false;
        let mut commit_readiness_restored = false;
        if matches!(item.commit_state.as_str(), "ready_to_commit" | "commit_failed") {
            crate::ingestion::IngestionService::transition_commit_state(
                workspace_id,
                input.ingestion_item_id,
                crate::ingestion::CommitState::NotReady,
                actor,
                Some("manual correction invalidated staged commit readiness".into()),
            )
            .await?;
            commit_state_reset = true;
            if matches!(item.review_state.as_str(), "ready" | "staging_effect_applied") {
                crate::ingestion::IngestionService::transition_commit_state(
                    workspace_id,
                    input.ingestion_item_id,
                    crate::ingestion::CommitState::ReadyToCommit,
                    actor,
                    Some("manual correction synchronously revalidated staged commit readiness".into()),
                )
                .await?;
                commit_readiness_restored = true;
            }
        }

        let feedback = insert_feedback_event(
            workspace_id,
            &item,
            "manual_correction",
            "positive",
            action_family,
            prior_value,
            new_value.clone(),
            prior_source_type,
            prior_source,
            input.reason.clone(),
            actor,
        )
        .await?;
        let (learned_rule, aggregation) =
            maybe_create_learned_candidate(workspace_id, &item, action_family, &feedback, actor).await?;
        let learned_candidate_disposition = aggregation.disposition.clone();

        let outcome = ManualCorrectionOutcome {
            feedback,
            learned_rule,
            learned_candidate_disposition,
            aggregation,
            cancelled_proposal_ids,
            commit_state_reset,
            commit_readiness_restored,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            operation,
            &input.idempotency_key,
            &canonical_request,
            &serde_json::to_value(&outcome).map_err(laravel::Error::from)?,
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`. Records negative not-this feedback without
    /// mutating staging or filtering future proposals silently.
    pub async fn not_this(
        input: NotThisInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<NegativeFeedbackOutcome> {
        require_feedback_user(actor, role)?;
        validate_reason(input.reason.as_deref())?;
        validate_idempotency_key(&input.idempotency_key)?;
        let action_family = validate_action_family(&input.action_family)?;
        let rejected_value = correction_value(
            action_family,
            input.target_account_id,
            input.target_party_id,
            input.tags.as_deref(),
        )?;
        if rejected_value.get("kind").and_then(Value::as_str) == Some("none") {
            return Err(laravel::Error::msg("not_this requires an explicit rejected value"));
        }
        let canonical_request = canonical_json(&json!({
            "schema_version": "books.rule_feedback.not_this.v1",
            "operation": "not_this",
            "ingestion_item_id": input.ingestion_item_id,
            "action_family": action_family,
            "rejected_value": rejected_value,
            "proposal_item_id": input.proposal_item_id,
            "reason": input.reason,
        }))?;
        let workspace_id = input.workspace_id;
        let operation = "not_this";
        lock_operation(workspace_id, operation, &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, operation, &input.idempotency_key).await? {
            return replay_operation(existing, &canonical_request);
        }

        lock_workspace(workspace_id).await?;
        let referenced_proposal_effect = if let Some(proposal_item_id) = input.proposal_item_id {
            Some(lock_proposal_item_effect(workspace_id, proposal_item_id).await?)
        } else {
            None
        };
        lock_assignment_advisory_in_canonical_order(workspace_id, &[input.ingestion_item_id]).await?;
        let item = lock_item_context(workspace_id, input.ingestion_item_id).await?;
        validate_feedback_target_kind(&item)?;
        if item.ingestion_state != "normalized" {
            return Err(laravel::Error::msg("feedback requires a normalized ingestion item"));
        }

        let (prior_value, prior_source_type, prior_source) = if let Some(row) = referenced_proposal_effect {
            let proposal_item_id = row.id;
            if !matches!(
                row.proposal_status.as_str(),
                "draft" | "pending_review" | "approved" | "applying"
            ) {
                return Err(laravel::Error::msg(
                    "not_this requires a live unapproved or in-flight proposal effect",
                ));
            }
            if row.ingestion_item_id != input.ingestion_item_id || row.action_family != action_family {
                return Err(laravel::Error::msg(
                    "not_this proposal item does not match the ingestion item and action family",
                ));
            }
            let proposed = proposal_effect_value(action_family, &row.effect)?;
            if canonical_json(&proposed)? != canonical_json(&rejected_value)? {
                return Err(laravel::Error::msg(
                    "not_this value does not match the referenced proposal effect",
                ));
            }
            let (source_type, source) = proposal_value_source(workspace_id, proposal_item_id).await?;
            (proposed, source_type, source)
        } else {
            let assignment = current_assignment_for_update(workspace_id, input.ingestion_item_id).await?;
            let current = assignment_value(assignment.as_ref(), action_family)?;
            if canonical_json(&current)? != canonical_json(&rejected_value)? {
                return Err(laravel::Error::msg(
                    "not_this value does not match the current staging assignment",
                ));
            }
            let (source_type, source) =
                current_value_source(workspace_id, input.ingestion_item_id, action_family, &current).await?;
            (current, source_type, source)
        };

        let feedback = insert_feedback_event(
            workspace_id,
            &item,
            "not_this",
            "negative",
            action_family,
            prior_value,
            none_value(),
            prior_source_type,
            prior_source,
            input.reason.clone(),
            actor,
        )
        .await?;
        let outcome = NegativeFeedbackOutcome {
            feedback,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            operation,
            &input.idempotency_key,
            &canonical_request,
            &serde_json::to_value(&outcome).map_err(laravel::Error::from)?,
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`. Rejects a whole unapproved pending proposal
    /// and records negative feedback for every staged category/party/tag effect in it.
    pub async fn reject_proposal(
        input: RejectProposalInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<RejectProposalOutcome> {
        if actor.actor_type != ActorType::User || actor.user_id.is_none() || !role.can_post_journals() {
            return Err(laravel::Error::msg(
                "rule_feedback_forbidden: proposal rejection requires explicit user approval authority",
            ));
        }
        validate_reason(input.reason.as_deref())?;
        validate_idempotency_key(&input.idempotency_key)?;
        let canonical_request = canonical_json(&json!({
            "schema_version": "books.rule_feedback.reject_proposal.v1",
            "operation": "reject_proposal",
            "proposal_id": input.proposal_id,
            "reason": input.reason,
        }))?;
        let workspace_id = input.workspace_id;
        let operation = "reject_proposal";
        lock_operation(workspace_id, operation, &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, operation, &input.idempotency_key).await? {
            return replay_operation(existing, &canonical_request);
        }

        lock_workspace(workspace_id).await?;
        let rejected_payload_version =
            ProposalService::reject_before_approval(workspace_id, input.proposal_id, actor, input.reason.clone())
                .await?;
        let effect_rows =
            proposal_effects_for_feedback(workspace_id, input.proposal_id, rejected_payload_version).await?;
        if effect_rows.len() > MAX_FEEDBACK_ITEMS {
            return Err(laravel::Error::msg("proposal rejection exceeds feedback item bound"));
        }
        let item_ids = effect_rows
            .iter()
            .map(|row| row.ingestion_item_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();

        lock_assignment_advisory_in_canonical_order(workspace_id, &item_ids).await?;
        let mut contexts = BTreeMap::new();
        for item_id in &item_ids {
            let item = lock_item_context(workspace_id, *item_id).await?;
            contexts.insert(*item_id, item);
        }

        let mut feedback = Vec::new();
        for row in effect_rows {
            let item = contexts
                .get(&row.ingestion_item_id)
                .ok_or_else(|| laravel::Error::msg("proposal feedback item context missing"))?;
            let rejected = proposal_effect_value(&row.action_family, &row.effect)?;
            let (source_type, source) = proposal_value_source(workspace_id, row.id).await?;
            feedback.push(
                insert_feedback_event(
                    workspace_id,
                    item,
                    "proposal_rejection",
                    "negative",
                    &row.action_family,
                    rejected,
                    none_value(),
                    source_type,
                    source,
                    input.reason.clone(),
                    actor,
                )
                .await?,
            );
        }

        let outcome = RejectProposalOutcome {
            proposal_id: input.proposal_id,
            status: "rejected".into(),
            feedback,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            operation,
            &input.idempotency_key,
            &canonical_request,
            &serde_json::to_value(&outcome).map_err(laravel::Error::from)?,
        )
        .await?;
        Ok(outcome)
    }
}

fn validate_action_family(raw: &str) -> laravel::Result<&str> {
    match raw {
        "assign_category" | "assign_party" | "add_tag" => Ok(raw),
        _ => Err(laravel::Error::msg(
            "feedback action_family must be assign_category, assign_party, or add_tag",
        )),
    }
}

fn correction_value(
    action_family: &str,
    account: Option<Uuid>,
    party: Option<Uuid>,
    tags: Option<&[String]>,
) -> laravel::Result<Value> {
    match action_family {
        "assign_category" => {
            if party.is_some() || tags.is_some() {
                return Err(laravel::Error::msg(
                    "assign_category feedback requires only target_account_id",
                ));
            }
            Ok(account.map_or_else(none_value, |id| json!({"kind": "account", "id": id.to_string()})))
        }
        "assign_party" => {
            if account.is_some() || tags.is_some() {
                return Err(laravel::Error::msg(
                    "assign_party feedback requires only target_party_id",
                ));
            }
            Ok(party.map_or_else(none_value, |id| json!({"kind": "party", "id": id.to_string()})))
        }
        "add_tag" => {
            if account.is_some() || party.is_some() {
                return Err(laravel::Error::msg("add_tag feedback requires only tags"));
            }
            let tags = tags.ok_or_else(|| laravel::Error::msg("add_tag feedback requires tags"))?;
            Ok(json!({"kind": "tags", "tags": canonical_tags(tags)?}))
        }
        _ => Err(laravel::Error::msg("unsupported feedback action family")),
    }
}

fn none_value() -> Value {
    json!({"kind": "none"})
}

fn cleared_feedback_value(value: &Value) -> bool {
    value.get("kind").and_then(Value::as_str) == Some("none")
        || (value.get("kind").and_then(Value::as_str) == Some("tags")
            && value.get("tags").and_then(Value::as_array).is_some_and(Vec::is_empty))
}

fn canonical_tags(raw: &[String]) -> laravel::Result<Vec<String>> {
    if raw.len() > MAX_TAGS_PER_CORRECTION {
        return Err(laravel::Error::msg("manual tag correction exceeds the rule tag bound"));
    }
    let mut tags = BTreeSet::new();
    for tag in raw {
        let normalized = normalize_rule_text(tag);
        if normalized.is_empty() || normalized.chars().count() > 128 {
            return Err(laravel::Error::msg(
                "manual correction tags must normalize to 1 to 128 characters",
            ));
        }
        tags.insert(normalized);
    }
    Ok(tags.into_iter().collect())
}

fn validate_reason(reason: Option<&str>) -> laravel::Result<()> {
    if reason.is_some_and(|reason| reason.len() > 1024) {
        return Err(laravel::Error::msg("feedback reason must be at most 1024 bytes"));
    }
    Ok(())
}

fn validate_idempotency_key(key: &str) -> laravel::Result<()> {
    if key.trim().is_empty() || key.len() > 256 {
        return Err(laravel::Error::msg("invalid rule feedback idempotency key"));
    }
    Ok(())
}

fn require_feedback_user(actor: IngestionActor, role: WorkspaceRole) -> laravel::Result<()> {
    if actor.actor_type != ActorType::User || actor.user_id.is_none() || !role.can_draft_journals() {
        return Err(laravel::Error::msg(
            "rule_feedback_forbidden: feedback requires an explicit user with draft authority",
        ));
    }
    Ok(())
}

async fn lock_workspace(workspace_id: Uuid) -> laravel::Result<()> {
    crate::lock_order::lock_workspace_no_key_update(workspace_id).await?;
    Ok(())
}

async fn lock_item_context(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<ItemContextRow> {
    db::query!(
        "SELECT i.id, i.description_normalized, i.direction, i.currency_code,
                i.ingestion_state, i.review_state, i.commit_state, e.target_kind, e.financial_account_id
         FROM ingestion_items i
         JOIN ingestion_envelopes e ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
         WHERE i.workspace_id = {workspace_id} AND i.id = {item_id}
         FOR UPDATE OF i"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("ingestion item not found"))
}

fn validate_manual_item_state(item: &ItemContextRow) -> laravel::Result<()> {
    validate_feedback_target_kind(item)?;
    if item.ingestion_state != "normalized" {
        return Err(laravel::Error::msg(
            "manual correction requires a normalized ingestion item",
        ));
    }
    if item.review_state == "rejected" {
        return Err(laravel::Error::msg(
            "manual correction cannot mutate a rejected ingestion item",
        ));
    }
    if matches!(
        item.commit_state.as_str(),
        "commit_in_progress"
            | "journal_draft_committed"
            | "journal_post_committed"
            | "statement_line_committed"
            | "commit_not_applicable"
    ) {
        return Err(laravel::Error::msg(format!(
            "manual correction is frozen at commit state {}",
            item.commit_state
        )));
    }
    Ok(())
}

fn validate_feedback_target_kind(item: &ItemContextRow) -> laravel::Result<()> {
    if item.target_kind != "ledger_transaction_candidate" {
        return Err(laravel::Error::msg(
            "rule feedback v1 supports only ledger transaction candidates",
        ));
    }
    Ok(())
}

async fn validate_correction_target(workspace_id: Uuid, action_family: &str, value: &Value) -> laravel::Result<()> {
    match (action_family, value.get("kind").and_then(Value::as_str)) {
        ("assign_category", Some("account")) => {
            let id = value_uuid(value, "id")?;
            let active: Option<bool> = db::query!(
                "SELECT is_active FROM accounts WHERE workspace_id = {workspace_id} AND id = {id} FOR UPDATE"
            )
            .scalar()
            .await?;
            if active != Some(true) {
                return Err(laravel::Error::msg(
                    "manual correction target account is missing or inactive",
                ));
            }
        }
        ("assign_party", Some("party")) => {
            let id = value_uuid(value, "id")?;
            let active: Option<bool> = db::query!(
                "SELECT is_active FROM parties WHERE workspace_id = {workspace_id} AND id = {id} FOR UPDATE"
            )
            .scalar()
            .await?;
            if active != Some(true) {
                return Err(laravel::Error::msg(
                    "manual correction target party is missing or inactive",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn value_uuid(value: &Value, field: &str) -> laravel::Result<Uuid> {
    value
        .get(field)
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .ok_or_else(|| laravel::Error::msg("feedback value target is not a UUID"))
}

async fn current_assignment_for_update(
    workspace_id: Uuid,
    item_id: Uuid,
) -> laravel::Result<Option<IngestionItemStagingAssignment>> {
    db::query!(
        "SELECT * FROM ingestion_item_staging_assignments
         WHERE workspace_id = {workspace_id} AND item_id = {item_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await
}

fn assignment_value(
    assignment: Option<&IngestionItemStagingAssignment>,
    action_family: &str,
) -> laravel::Result<Value> {
    match action_family {
        "assign_category" => Ok(assignment
            .and_then(|row| row.assigned_account_id)
            .map_or_else(none_value, |id| json!({"kind": "account", "id": id.to_string()}))),
        "assign_party" => Ok(assignment
            .and_then(|row| row.assigned_party_id)
            .map_or_else(none_value, |id| json!({"kind": "party", "id": id.to_string()}))),
        "add_tag" => {
            let tags = assignment
                .and_then(|row| row.tags.as_array())
                .map(|tags| {
                    tags.iter()
                        .map(|tag| {
                            tag.as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| laravel::Error::msg("staging assignment tags must be strings"))
                        })
                        .collect::<laravel::Result<Vec<_>>>()
                })
                .transpose()?
                .unwrap_or_default();
            Ok(json!({"kind": "tags", "tags": canonical_tags(&tags)?}))
        }
        _ => Err(laravel::Error::msg("unsupported feedback action family")),
    }
}

async fn apply_manual_assignment(
    workspace_id: Uuid,
    item_id: Uuid,
    action_family: &str,
    value: &Value,
    existing: Option<&IngestionItemStagingAssignment>,
) -> laravel::Result<()> {
    let tags_json;
    let account;
    let party;
    match action_family {
        "assign_category" => {
            account = if value.get("kind").and_then(Value::as_str) == Some("account") {
                Some(value_uuid(value, "id")?)
            } else {
                None
            };
            party = None;
            tags_json = None;
        }
        "assign_party" => {
            party = if value.get("kind").and_then(Value::as_str) == Some("party") {
                Some(value_uuid(value, "id")?)
            } else {
                None
            };
            account = None;
            tags_json = None;
        }
        "add_tag" => {
            let tags = value
                .get("tags")
                .and_then(Value::as_array)
                .ok_or_else(|| laravel::Error::msg("tag feedback value missing tags"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| laravel::Error::msg("tag feedback values must be strings"))
                })
                .collect::<laravel::Result<Vec<_>>>()?;
            tags_json = Some(json!(tags));
            account = None;
            party = None;
        }
        _ => return Err(laravel::Error::msg("unsupported feedback action family")),
    }

    if let Some(existing) = existing {
        let assigned_account = if action_family == "assign_category" {
            account
        } else {
            existing.assigned_account_id
        };
        let assigned_party = if action_family == "assign_party" {
            party
        } else {
            existing.assigned_party_id
        };
        let tags = tags_json.unwrap_or_else(|| existing.tags.clone());
        let assignment_id = existing.id;
        db::query!(
            "UPDATE ingestion_item_staging_assignments
             SET assigned_account_id = {assigned_account}, assigned_party_id = {assigned_party}, tags = {tags},
                 assignment_version = assignment_version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {assignment_id}"
        )
        .update()
        .await?;
    } else {
        let id = str::uuid();
        let tags = tags_json.unwrap_or_else(|| json!([]));
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (
                 id, workspace_id, item_id, assigned_account_id, assigned_party_id, tags
             ) VALUES ({id}, {workspace_id}, {item_id}, {account}, {party}, {tags})"
        )
        .insert()
        .await?;
    }
    Ok(())
}

async fn cancel_affected_unapproved_proposals(
    workspace_id: Uuid,
    item_id: Uuid,
    action_family: &str,
    actor: IngestionActor,
    reason: Option<String>,
) -> laravel::Result<(Vec<Uuid>, Vec<InvalidatedProposalEffect>)> {
    let candidate_proposal_ids: Vec<Uuid> = db::query!(
        "SELECT DISTINCT p.id
         FROM proposal_items pi
         JOIN proposals p ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
         WHERE pi.workspace_id = {workspace_id}
           AND pi.ingestion_item_id = {item_id}
           AND pi.action_family = {action_family}
           AND p.status IN ('draft', 'pending_review', 'approved', 'applying')
         ORDER BY p.id"
    )
    .select_as()
    .await?;

    let mut rows = Vec::new();
    for proposal_id in candidate_proposal_ids {
        let proposal = crate::proposals::lock_proposal(workspace_id, proposal_id).await?;
        if !matches!(
            proposal.status.as_str(),
            "draft" | "pending_review" | "approved" | "applying"
        ) {
            continue;
        }
        let active_payload_version_id = proposal.active_payload_version_id;
        let active_rows: Vec<ProposalItemEffectRow> = db::query!(
            "SELECT pi.id, pi.proposal_id, pi.ingestion_item_id, pi.action_family, pi.effect, p.status AS proposal_status
             FROM proposal_items pi
             JOIN proposals p ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
             WHERE pi.workspace_id = {workspace_id}
               AND pi.proposal_id = {proposal_id}
               AND pi.ingestion_item_id = {item_id}
               AND pi.action_family = {action_family}
               AND pi.outcome_status IS NULL
               AND pi.payload_version_id = {active_payload_version_id}
             ORDER BY pi.id"
        )
        .select_as()
        .await?;
        rows.extend(active_rows);
    }

    if rows.len() > 1 {
        return Err(laravel::Error::msg(
            "manual correction cannot choose among multiple overlapping active proposal effects; cancel or revise the overlapping proposals first",
        ));
    }
    let invalidated = rows
        .iter()
        .map(|row| InvalidatedProposalEffect {
            proposal_item_id: row.id,
            effect: row.effect.clone(),
        })
        .collect::<Vec<_>>();
    let mut cancelled = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        if matches!(row.proposal_status.as_str(), "approved" | "applying") {
            return Err(laravel::Error::msg(
                "manual correction cannot override an approved or applying proposal",
            ));
        }
        if seen.insert(row.proposal_id) {
            ProposalService::cancel_before_approval_with_item_outcome_reason(
                workspace_id,
                row.proposal_id,
                actor,
                reason
                    .clone()
                    .or_else(|| Some("manual correction invalidated overlapping proposal".into())),
                Some("manual_correction_invalidated"),
            )
            .await?;
            cancelled.push(row.proposal_id);
        }
    }
    Ok((cancelled, invalidated))
}

async fn lock_proposal_item_effect(
    workspace_id: Uuid,
    proposal_item_id: Uuid,
) -> laravel::Result<ProposalItemEffectRow> {
    let proposal_id: Option<Uuid> = db::query!(
        "SELECT proposal_id FROM proposal_items WHERE workspace_id = {workspace_id} AND id = {proposal_item_id}"
    )
    .scalar()
    .await?;
    let proposal_id = proposal_id.ok_or_else(|| laravel::Error::msg("proposal item not found"))?;
    let proposal = crate::proposals::lock_proposal(workspace_id, proposal_id).await?;
    let active_payload_version_id = proposal.active_payload_version_id;
    db::query!(
        "SELECT pi.id, pi.proposal_id, pi.ingestion_item_id, pi.action_family, pi.effect, p.status AS proposal_status
         FROM proposal_items pi
         JOIN proposals p ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
         WHERE pi.workspace_id = {workspace_id}
           AND pi.id = {proposal_item_id}
           AND pi.payload_version_id = {active_payload_version_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("proposal item not found in the active payload version"))
}

async fn proposal_effects_for_feedback(
    workspace_id: Uuid,
    proposal_id: Uuid,
    active_payload_version_id: Uuid,
) -> laravel::Result<Vec<ProposalItemEffectRow>> {
    db::query!(
        "SELECT pi.id, pi.proposal_id, pi.ingestion_item_id, pi.action_family, pi.effect, p.status AS proposal_status
         FROM proposal_items pi
         JOIN proposals p ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
         WHERE pi.workspace_id = {workspace_id}
           AND pi.proposal_id = {proposal_id}
           AND pi.payload_version_id = {active_payload_version_id}
           AND pi.action_family IN ('assign_category', 'assign_party', 'add_tag')
         ORDER BY pi.ingestion_item_id, pi.action_family, pi.id"
    )
    .select_as()
    .await
}

fn proposal_effect_value(action_family: &str, effect: &Value) -> laravel::Result<Value> {
    match action_family {
        "assign_category" => {
            let raw = effect
                .get("target_account_id")
                .and_then(Value::as_str)
                .ok_or_else(|| laravel::Error::msg("assign_category proposal effect missing target"))?;
            Ok(json!({"kind": "account", "id": raw}))
        }
        "assign_party" => {
            let raw = effect
                .get("target_party_id")
                .and_then(Value::as_str)
                .ok_or_else(|| laravel::Error::msg("assign_party proposal effect missing target"))?;
            Ok(json!({"kind": "party", "id": raw}))
        }
        "add_tag" => {
            let tags = effect
                .get("tags")
                .and_then(Value::as_array)
                .ok_or_else(|| laravel::Error::msg("add_tag proposal effect missing tags"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| laravel::Error::msg("add_tag proposal effect tags must be strings"))
                })
                .collect::<laravel::Result<Vec<_>>>()?;
            Ok(json!({"kind": "tags", "tags": canonical_tags(&tags)?}))
        }
        _ => Err(laravel::Error::msg("unsupported feedback action family")),
    }
}

async fn proposal_value_source(workspace_id: Uuid, proposal_item_id: Uuid) -> laravel::Result<(String, Value)> {
    let rules: Vec<RuleSourceRow> = db::query!(
        "SELECT brv.rule_id, rpi.rule_version_id, rpi.proposal_id, rpi.proposal_item_id, pi.effect
         FROM rule_proposal_items rpi
         JOIN business_rule_versions brv
           ON brv.workspace_id = rpi.workspace_id AND brv.id = rpi.rule_version_id
         JOIN proposal_items pi
           ON pi.workspace_id = rpi.workspace_id AND pi.id = rpi.proposal_item_id
         WHERE rpi.workspace_id = {workspace_id} AND rpi.proposal_item_id = {proposal_item_id}
         ORDER BY brv.rule_id, rpi.rule_version_id"
    )
    .select_as()
    .await?;
    if !rules.is_empty() {
        return Ok((
            "rule".into(),
            json!({
                "kind": "rule",
                "rule_ids": rules.iter().map(|row| row.rule_id).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>(),
                "rule_version_ids": rules.iter().map(|row| row.rule_version_id).collect::<Vec<_>>(),
                "proposal_id": rules[0].proposal_id,
                "proposal_item_id": rules[0].proposal_item_id,
            }),
        ));
    }
    let proposal: Option<ProposalSourceRow> = db::query!(
        "SELECT pi.proposal_id, pi.id AS proposal_item_id, p.actor_type, pi.effect
         FROM proposal_items pi
         JOIN proposals p ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
         WHERE pi.workspace_id = {workspace_id} AND pi.id = {proposal_item_id}"
    )
    .select_one_as()
    .await?;
    let Some(proposal) = proposal else {
        return Err(laravel::Error::msg("proposal feedback source is missing"));
    };
    let source_type = if proposal.actor_type == "agent" {
        "agent"
    } else {
        "manual"
    };
    Ok((
        source_type.into(),
        json!({
            "kind": source_type,
            "proposal_id": proposal.proposal_id,
            "proposal_item_id": proposal.proposal_item_id,
        }),
    ))
}

async fn current_value_source(
    workspace_id: Uuid,
    item_id: Uuid,
    action_family: &str,
    value: &Value,
) -> laravel::Result<(String, Value)> {
    let value_key = canonical_json(value)?;
    let rules: Vec<RuleSourceRow> = db::query!(
        "SELECT brv.rule_id, rea.rule_version_id, rea.proposal_id, rea.proposal_item_id, pi.effect
         FROM rule_effect_applications rea
         JOIN business_rule_versions brv
           ON brv.workspace_id = rea.workspace_id AND brv.id = rea.rule_version_id
         JOIN proposal_items pi
           ON pi.workspace_id = rea.workspace_id AND pi.id = rea.proposal_item_id
         WHERE rea.workspace_id = {workspace_id}
           AND rea.ingestion_item_id = {item_id}
           AND rea.action_family = {action_family}
         ORDER BY rea.created_at DESC, rea.id DESC"
    )
    .select_as()
    .await?;
    let mut matching_rules = Vec::new();
    for row in rules {
        if canonical_json(&proposal_effect_value(action_family, &row.effect)?)? == value_key {
            matching_rules.push(row);
        }
    }
    if !matching_rules.is_empty() {
        return Ok((
            "rule".into(),
            json!({
                "kind": "rule",
                "rule_ids": matching_rules.iter().map(|row| row.rule_id).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>(),
                "rule_version_ids": matching_rules.iter().map(|row| row.rule_version_id).collect::<Vec<_>>(),
                "proposal_id": matching_rules[0].proposal_id,
                "proposal_item_id": matching_rules[0].proposal_item_id,
            }),
        ));
    }

    let applied_rows: Vec<ProposalSourceRow> = db::query!(
        "SELECT pea.proposal_id, pea.proposal_item_id, p.actor_type, pi.effect
         FROM proposal_effect_applications pea
         JOIN proposals p ON p.workspace_id = pea.workspace_id AND p.id = pea.proposal_id
         JOIN proposal_items pi
           ON pi.workspace_id = pea.workspace_id AND pi.id = pea.proposal_item_id
         WHERE pea.workspace_id = {workspace_id}
           AND pea.ingestion_item_id = {item_id}
           AND pea.action_family = {action_family}
           AND pea.outcome_status = 'applied'
         ORDER BY pea.created_at DESC, pea.id DESC"
    )
    .select_as()
    .await?;
    for applied in applied_rows {
        if canonical_json(&proposal_effect_value(action_family, &applied.effect)?)? != value_key {
            continue;
        }
        let source_type = if applied.actor_type == "agent" {
            "agent"
        } else {
            "manual"
        };
        return Ok((
            source_type.into(),
            json!({
                "kind": source_type,
                "proposal_id": applied.proposal_id,
                "proposal_item_id": applied.proposal_item_id,
            }),
        ));
    }

    let manual_rows: Vec<ManualSourceRow> = db::query!(
        "SELECT id, new_value
         FROM rule_feedback_events
         WHERE workspace_id = {workspace_id}
           AND ingestion_item_id = {item_id}
           AND feedback_kind = 'manual_correction'
           AND polarity = 'positive'
           AND action_family = {action_family}
         ORDER BY feedback_sequence DESC"
    )
    .select_as()
    .await?;
    for manual in manual_rows {
        if canonical_json(&manual.new_value)? == value_key {
            let feedback_event_id = manual.id;
            return Ok((
                "manual".into(),
                json!({
                    "kind": "manual",
                    "feedback_event_id": feedback_event_id,
                }),
            ));
        }
    }

    if value.get("kind").and_then(Value::as_str) == Some("none") {
        Ok(("none".into(), json!({"kind": "none"})))
    } else {
        Ok(("unattributed".into(), json!({"kind": "unattributed"})))
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_feedback_event(
    workspace_id: Uuid,
    item: &ItemContextRow,
    feedback_kind: &str,
    polarity: &str,
    action_family: &str,
    prior_value: Value,
    new_value: Value,
    prior_source_type: String,
    prior_source: Value,
    reason: Option<String>,
    actor: IngestionActor,
) -> laravel::Result<FeedbackEventOutcome> {
    let id = str::uuid();
    let target_value = if polarity == "positive" {
        &new_value
    } else {
        &prior_value
    };
    let group_key = feedback_group_key(workspace_id, item, action_family)?;
    let value_key = feedback_value_key(target_value)?;
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor
        .user_id
        .ok_or_else(|| laravel::Error::msg("feedback requires a user actor"))?;
    let correlation_id = actor.correlation_id;
    let item_id = item.id;
    let pattern = feedback_pattern(item);
    let direction = item.direction.clone();
    let currency = item.currency_code.clone();
    let target_kind = item.target_kind.clone();
    let financial_account_id = item.financial_account_id;
    db::query!(
        "INSERT INTO rule_feedback_events (
             id, workspace_id, ingestion_item_id, feedback_kind, polarity, action_family,
             pattern_description_normalized, direction, currency_code, target_kind, financial_account_id,
             prior_value, new_value, prior_source_type, prior_source,
             feedback_group_key, target_value_sha256, reason,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {item_id}, {feedback_kind}, {polarity}, {action_family},
             {pattern}, {direction}, {currency}, {target_kind}, {financial_account_id},
             {prior_value}, {new_value}, {prior_source_type}, {prior_source},
             {group_key}, {value_key}, {reason}, {actor_type}, {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(FeedbackEventOutcome {
        id,
        ingestion_item_id: item.id,
        feedback_kind: feedback_kind.into(),
        polarity: polarity.into(),
        action_family: action_family.into(),
        financial_account_id,
        prior_value,
        new_value,
        prior_source_type,
        prior_source,
        feedback_group_key: group_key,
        target_value_sha256: value_key,
    })
}

async fn maybe_create_learned_candidate(
    workspace_id: Uuid,
    item: &ItemContextRow,
    action_family: &str,
    triggering: &FeedbackEventOutcome,
    actor: IngestionActor,
) -> laravel::Result<(Option<LearnedRuleCandidateOutcome>, LearnedAggregationSummary)> {
    let group_key = triggering.feedback_group_key.clone();
    let rows: Vec<FeedbackEventRow> = db::query!(
        "SELECT id, ingestion_item_id, polarity, new_value
         FROM rule_feedback_events
         WHERE workspace_id = {workspace_id} AND feedback_group_key = {group_key}
         ORDER BY feedback_sequence ASC"
    )
    .select_as()
    .await?;

    let mut latest_by_item: BTreeMap<Uuid, &FeedbackEventRow> = BTreeMap::new();
    for row in &rows {
        latest_by_item.insert(row.ingestion_item_id, row);
    }

    let mut positive_value_keys: BTreeMap<String, Value> = BTreeMap::new();
    let mut positive_latest_ids = BTreeSet::new();
    let mut negative_item_count = 0usize;
    for row in latest_by_item.values() {
        if row.polarity == "positive" {
            let key = canonical_json(&row.new_value)?;
            positive_value_keys.insert(key, row.new_value.clone());
            positive_latest_ids.insert(row.id);
        } else {
            negative_item_count += 1;
        }
    }
    let positive_item_count = positive_latest_ids.len();
    let consensus_value = if positive_value_keys.len() == 1 {
        positive_value_keys.values().next().cloned()
    } else {
        None
    };
    let conflict_values = if positive_value_keys.len() > 1 {
        positive_value_keys.values().cloned().collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut summary = LearnedAggregationSummary {
        feedback_group_key: group_key.clone(),
        threshold: LEARNED_CANDIDATE_THRESHOLD,
        positive_item_count,
        negative_item_count,
        consensus_value: consensus_value.clone(),
        conflict_values,
        candidate: existing_learned_candidate(workspace_id, &group_key).await?,
        disposition: "insufficient_consensus".into(),
        disposition_reason: None,
    };

    if summary.candidate.is_some() {
        summary.disposition = "already_exists".into();
        summary.disposition_reason =
            Some("an immutable learned candidate already exists for this feedback group".into());
        return Ok((None, summary));
    }
    if cleared_feedback_value(&triggering.new_value) || consensus_value.as_ref().is_some_and(cleared_feedback_value) {
        summary.disposition = "cleared_value".into();
        summary.disposition_reason = Some("explicit clears never become no-op learned actions".into());
        return Ok((None, summary));
    }
    if positive_value_keys.len() > 1 {
        summary.disposition = "conflicting_latest_values".into();
        summary.disposition_reason = Some("latest positive corrections disagree across items".into());
        return Ok((None, summary));
    }
    let Some((positive_key, positive_value)) = positive_value_keys.into_iter().next() else {
        summary.disposition_reason = Some("no latest positive correction evidence exists".into());
        return Ok((None, summary));
    };
    let contributing = rows
        .iter()
        .filter(|row| {
            positive_latest_ids.contains(&row.id)
                && canonical_json(&row.new_value).ok().as_deref() == Some(positive_key.as_str())
        })
        .collect::<Vec<_>>();
    if contributing.len() < LEARNED_CANDIDATE_THRESHOLD {
        summary.disposition_reason = Some("fewer than two distinct items agree on the latest positive value".into());
        return Ok((None, summary));
    }

    let pattern = feedback_pattern(item);
    if pattern.chars().count() > MAX_TEXT_CHARS {
        summary.disposition = "unrepresentable".into();
        summary.disposition_reason = Some(format!(
            "canonical description exceeds the {MAX_TEXT_CHARS}-character rule DSL boundary"
        ));
        return Ok((None, summary));
    }

    let feedback_event_ids = contributing.iter().map(|row| row.id).collect::<Vec<_>>();
    let feedback_event_chain_sha256 =
        domain_hash(FEEDBACK_PROVENANCE_DOMAIN, &canonical_json(&json!(feedback_event_ids))?);

    let action = match action_family {
        "assign_category" => json!({"family": "assign_category", "target_account_id": positive_value.get("id")}),
        "assign_party" => json!({"family": "assign_party", "target_party_id": positive_value.get("id")}),
        "add_tag" => json!({"family": "add_tag", "tags": positive_value.get("tags")}),
        _ => return Err(laravel::Error::msg("unsupported learned action family")),
    };
    let financial_account_condition = match item.financial_account_id {
        Some(financial_account_id) => json!({
            "field": "financial_account_id",
            "op": "eq",
            "value": financial_account_id.to_string(),
        }),
        None => json!({"field": "financial_account_id", "op": "is_null"}),
    };
    let conditions = json!([
        {"field": "description_normalized", "op": "eq", "value": pattern},
        {"field": "direction", "op": "eq", "value": item.direction},
        {"field": "currency_code", "op": "eq", "value": item.currency_code},
        {"field": "target_kind", "op": "eq", "value": item.target_kind},
        financial_account_condition,
    ]);
    let ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": conditions},
        "actions": [action],
    });
    let provenance_summary = json!({
        "schema_version": "books.rule_feedback.learned_candidate.v1",
        "name": learned_candidate_name(&feedback_pattern(item)),
        "source": "correction_feedback",
        "feedback_group_key": group_key,
        "financial_account_id": item.financial_account_id,
        "feedback_event_count": feedback_event_ids.len(),
        "feedback_event_chain_sha256": feedback_event_chain_sha256,
        "aggregation": {
            "threshold": LEARNED_CANDIDATE_THRESHOLD,
            "pattern": "exact_normalized_description_direction_currency_target_kind_financial_account",
            "conflict_semantics": "latest feedback per ingestion item; only latest positive corrections count, contradictory latest values prevent creation, and latest negative rows contribute no positive evidence",
        },
    });
    let idempotency_key = format!("{LEARNED_FEEDBACK_IDEMPOTENCY_PREFIX}{group_key}");
    let created = match BusinessRuleService::create(
        NewBusinessRuleInput {
            workspace_id,
            owner_user_id: None,
            origin: RuleOrigin::Workspace,
            priority: 0,
            initial_status: BusinessRuleStatus::Learned,
            ast,
            provenance_summary,
            agent_provenance: None,
            idempotency_key,
        },
        IngestionActor::system(actor.correlation_id),
        WorkspaceRole::Owner,
    )
    .await
    {
        Ok(created) => created,
        Err(err) if err.to_string().contains("business_rule_idempotency_conflict") => {
            if let Some(candidate) = existing_learned_candidate(workspace_id, &group_key).await? {
                summary.candidate = Some(candidate);
                summary.disposition = "already_exists".into();
                summary.disposition_reason =
                    Some("an immutable learned candidate already exists for this feedback group".into());
            } else {
                summary.disposition = "idempotency_conflict".into();
                summary.disposition_reason = Some(
                    "the reserved learned-candidate idempotency key is occupied by a different rule request".into(),
                );
            }
            return Ok((None, summary));
        }
        Err(err) => return Err(err),
    };
    summary.candidate = Some(LearnedCandidateReference {
        rule_id: created.rule_id,
        version_id: created.version_id,
        status: created.status.clone(),
        canonical_sha256: created.canonical_sha256.clone(),
    });
    if created.idempotent_replay {
        summary.disposition = "already_exists".into();
        summary.disposition_reason = Some("the learned candidate creation request replayed exactly".into());
        return Ok((None, summary));
    }
    insert_feedback_provenance(workspace_id, &created, &feedback_event_ids).await?;
    summary.disposition = "created".into();
    Ok((
        Some(LearnedRuleCandidateOutcome {
            rule_id: created.rule_id,
            version_id: created.version_id,
            status: created.status,
            canonical_sha256: created.canonical_sha256,
            feedback_event_ids,
        }),
        summary,
    ))
}

async fn existing_learned_candidate(
    workspace_id: Uuid,
    group_key: &str,
) -> laravel::Result<Option<LearnedCandidateReference>> {
    #[derive(db::FromRow)]
    struct ExistingCandidateRow {
        rule_id: Uuid,
        version_id: Uuid,
        status: String,
        canonical_sha256: String,
    }

    let row: Option<ExistingCandidateRow> = db::query!(
        "SELECT p.rule_id, p.rule_version_id AS version_id, br.status, rv.canonical_sha256
         FROM business_rule_feedback_provenance p
         JOIN rule_feedback_events e
           ON e.workspace_id = p.workspace_id AND e.id = p.feedback_event_id
         JOIN business_rules br
           ON br.workspace_id = p.workspace_id AND br.id = p.rule_id
         JOIN business_rule_versions rv
           ON rv.workspace_id = p.workspace_id AND rv.id = p.rule_version_id
         JOIN business_rule_operation_idempotency op
           ON op.workspace_id = br.workspace_id
          AND op.rule_id = br.id
          AND op.operation = 'create'
         WHERE p.workspace_id = {workspace_id}
           AND e.feedback_group_key = {group_key}
           AND br.creation_actor_type = 'system'
           AND op.idempotency_key = 'learned-feedback:' || e.feedback_group_key
         ORDER BY rv.version_number ASC, p.position ASC
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    Ok(row.map(|row| LearnedCandidateReference {
        rule_id: row.rule_id,
        version_id: row.version_id,
        status: row.status,
        canonical_sha256: row.canonical_sha256,
    }))
}

async fn insert_feedback_provenance(
    workspace_id: Uuid,
    created: &BusinessRuleOutcome,
    feedback_event_ids: &[Uuid],
) -> laravel::Result<()> {
    for (index, feedback_event_id) in feedback_event_ids.iter().enumerate() {
        let id = str::uuid();
        let rule_id = created.rule_id;
        let version_id = created.version_id;
        let position = index as i32 + 1;
        db::query!(
            "INSERT INTO business_rule_feedback_provenance (
                 id, workspace_id, rule_id, rule_version_id, feedback_event_id, position
             ) VALUES ({id}, {workspace_id}, {rule_id}, {version_id}, {feedback_event_id}, {position})
             ON CONFLICT (workspace_id, rule_version_id, feedback_event_id) DO NOTHING"
        )
        .insert()
        .await?;
    }
    Ok(())
}

fn feedback_group_key(workspace_id: Uuid, item: &ItemContextRow, action_family: &str) -> laravel::Result<String> {
    let canonical = canonical_json(&json!({
        "workspace_id": workspace_id,
        "action_family": action_family,
        "description_normalized": feedback_pattern(item),
        "direction": item.direction,
        "currency_code": item.currency_code,
        "target_kind": item.target_kind,
        "financial_account_id": item.financial_account_id,
    }))?;
    Ok(domain_hash(FEEDBACK_GROUP_DOMAIN, &canonical))
}

fn feedback_pattern(item: &ItemContextRow) -> String {
    normalize_rule_text(&item.description_normalized)
}

fn learned_candidate_name(pattern: &str) -> String {
    let mut chars = pattern.chars();
    let mut prefix = chars.by_ref().take(120).collect::<String>();
    if chars.next().is_some() {
        prefix.push('…');
    }
    format!("Learned correction: {prefix}")
}

fn feedback_value_key(value: &Value) -> laravel::Result<String> {
    Ok(domain_hash(FEEDBACK_VALUE_DOMAIN, &canonical_json(value)?))
}

fn domain_hash(domain: &str, canonical: &str) -> String {
    let mut bytes = domain.as_bytes().to_vec();
    bytes.extend_from_slice(canonical.as_bytes());
    hex::encode(Sha256::digest(bytes))
}

async fn lock_operation(workspace_id: Uuid, operation: &str, key: &str) -> laravel::Result<()> {
    let lock_key = format!("rule-feedback-operation:{workspace_id}:{operation}:{key}");
    db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
        .statement()
        .await?;
    Ok(())
}

async fn find_operation(workspace_id: Uuid, operation: &str, key: &str) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        "SELECT canonical_request_json, result_json
         FROM rule_feedback_operation_idempotency
         WHERE workspace_id = {workspace_id} AND operation = {operation} AND idempotency_key = {key}"
    )
    .select_one_as()
    .await
}

fn replay_operation<T: Serialize + DeserializeOwned>(
    existing: OperationRow,
    canonical_request: &str,
) -> laravel::Result<T> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "rule_feedback_idempotency_conflict: idempotency key was already used with a different request",
        ));
    }
    let mut outcome: T = serde_json::from_value(existing.result_json).map_err(laravel::Error::from)?;
    set_replay_flag(&mut outcome)?;
    Ok(outcome)
}

fn set_replay_flag<T: Serialize + DeserializeOwned>(outcome: &mut T) -> laravel::Result<()> {
    let value = serde_json::to_value(&outcome).map_err(laravel::Error::from)?;
    let mut object = value
        .as_object()
        .cloned()
        .ok_or_else(|| laravel::Error::msg("rule feedback replay result is not an object"))?;
    object.insert("idempotent_replay".into(), Value::Bool(true));
    *outcome = serde_json::from_value(Value::Object(object)).map_err(laravel::Error::from)?;
    Ok(())
}

async fn insert_operation(
    workspace_id: Uuid,
    operation: &str,
    key: &str,
    canonical_request: &str,
    result: &Value,
) -> laravel::Result<()> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO rule_feedback_operation_idempotency (
             id, workspace_id, operation, idempotency_key, canonical_request_json, result_json
         ) VALUES ({id}, {workspace_id}, {operation}, {key}, {canonical_request}, {result})"
    )
    .insert()
    .await?;
    Ok(())
}
