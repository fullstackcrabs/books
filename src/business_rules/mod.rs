use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

use crate::ingestion::{ActorType, IngestionActor};
use crate::models::{
    Account, BusinessRule, BusinessRuleVersion, FinancialAccount, Party, RuleSimulation, Workspace, WorkspaceRole,
};
use crate::proposals::{AgentProvenance, canonical_json};
use crate::rules::{
    EvaluationContext, OutputEffect, ReviewRoute, RowEvaluation, RuleOrigin, RuleRowInput, RuleVersion, evaluate_rules,
};

pub const MAX_SIMULATION_INPUT_ROWS: usize = 1_000;
pub const MAX_SIMULATION_RULE_VERSIONS: usize = 500;
pub const MAX_SIMULATION_TTL_SECONDS: i64 = 86_400;
pub const LEARNED_FEEDBACK_IDEMPOTENCY_PREFIX: &str = "learned-feedback:";

const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
const MAX_AGENT_TEXT_BYTES: usize = 256;
const SIMULATION_HASH_DOMAIN: &str = "books.rules.simulation_snapshot.v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusinessRuleStatus {
    Learned,
    Suggested,
    Draft,
    PendingApproval,
    Approved,
    Enabled,
    Disabled,
    Rejected,
    Superseded,
}

impl BusinessRuleStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Learned => "learned",
            Self::Suggested => "suggested",
            Self::Draft => "draft",
            Self::PendingApproval => "pending_approval",
            Self::Approved => "approved",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(raw: &str) -> laravel::Result<Self> {
        match raw {
            "learned" => Ok(Self::Learned),
            "suggested" => Ok(Self::Suggested),
            "draft" => Ok(Self::Draft),
            "pending_approval" => Ok(Self::PendingApproval),
            "approved" => Ok(Self::Approved),
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            "rejected" => Ok(Self::Rejected),
            "superseded" => Ok(Self::Superseded),
            _ => Err(laravel::Error::msg(format!("invalid business rule status '{raw}'"))),
        }
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Learned => matches!(next, Self::Suggested | Self::Rejected),
            Self::Suggested => matches!(next, Self::Draft | Self::Rejected),
            Self::Draft => matches!(next, Self::PendingApproval | Self::Rejected),
            Self::PendingApproval => matches!(next, Self::Approved | Self::Rejected),
            Self::Approved => matches!(next, Self::Enabled | Self::Disabled),
            Self::Enabled => matches!(next, Self::Disabled | Self::Superseded),
            Self::Disabled => matches!(next, Self::Enabled | Self::Superseded),
            Self::Rejected => next == Self::Draft,
            Self::Superseded => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewBusinessRuleInput {
    pub workspace_id: Uuid,
    pub owner_user_id: Option<i64>,
    pub origin: RuleOrigin,
    pub priority: i64,
    pub initial_status: BusinessRuleStatus,
    pub ast: Value,
    pub provenance_summary: Value,
    pub agent_provenance: Option<AgentProvenance>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct EditBusinessRuleInput {
    pub workspace_id: Uuid,
    pub rule_id: Uuid,
    pub priority: i64,
    pub ast: Value,
    pub provenance_summary: Value,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct TransitionBusinessRuleInput {
    pub workspace_id: Uuid,
    pub rule_id: Uuid,
    pub target_status: BusinessRuleStatus,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct NewRuleSimulationInput {
    pub workspace_id: Uuid,
    pub rule_version_ids: Vec<Uuid>,
    pub ingestion_item_ids: Vec<Uuid>,
    pub expires_in_seconds: i64,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessRuleOutcome {
    pub rule_id: Uuid,
    pub version_id: Uuid,
    pub version_number: i32,
    pub status: String,
    pub canonical_sha256: String,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSimulationOutcome {
    pub simulation_id: Uuid,
    pub snapshot_sha256: String,
    pub evaluation_count: i64,
    pub inert_preview: bool,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimulationFreshness {
    Fresh,
    Expired,
    Stale,
}

pub struct BusinessRuleService;

impl BusinessRuleService {
    /// Must run inside `with_workspace_context`; operation replay and lifecycle fencing use transaction-scoped locks.
    pub async fn create(
        input: NewBusinessRuleInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<BusinessRuleOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        if input.idempotency_key.starts_with(LEARNED_FEEDBACK_IDEMPOTENCY_PREFIX)
            && actor.actor_type != ActorType::System
        {
            return Err(laravel::Error::msg(
                "business_rule_reserved_idempotency_namespace: learned-feedback keys are reserved for system-generated candidates",
            ));
        }
        validate_agent_provenance(input.agent_provenance.as_ref())?;
        validate_provenance_summary(&input.provenance_summary)?;
        let parsed = parse_rule_ast(&input.ast, input.origin, input.priority)?;
        let canonical_request = canonical_create_request(&input, &parsed)?;
        let workspace_id = input.workspace_id;
        lock_operation(workspace_id, "create", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "create", &input.idempotency_key).await? {
            return replay_rule_or_conflict(existing, &canonical_request);
        }
        validate_create_actor(&input, &actor, role)?;

        if let Some(owner_user_id) = input.owner_user_id {
            let workspace_id = input.workspace_id;
            let is_member: bool = db::query!(
                "SELECT EXISTS(
                     SELECT 1 FROM workspace_members
                     WHERE workspace_id = {workspace_id} AND user_id = {owner_user_id}
                 )"
            )
            .scalar()
            .await?
            .unwrap_or(false);
            if !is_member {
                return Err(laravel::Error::msg(
                    "business_rule_owner_forbidden: owner_user_id must belong to the workspace",
                ));
            }
        }
        let status = if actor.actor_type == ActorType::User {
            input.initial_status
        } else {
            BusinessRuleStatus::Learned
        };
        let rule_id = str::uuid();
        let version_id = str::uuid();
        let correlation_id = actor.correlation_id;
        let actor_type = actor.actor_type.as_str();
        let actor_user_id = actor.user_id;
        let owner_user_id = input.owner_user_id;
        let origin = rule_origin_str(input.origin);
        let priority = input.priority;
        let provenance = input.provenance_summary.clone();
        let agent = input.agent_provenance.as_ref().map(agent_provenance_json);
        let status_raw = status.as_str();
        let canonical_ast = parsed.canonical_ast_json().to_owned();
        let canonical_hash = parsed.canonical_sha256().to_owned();
        let approval_metadata = json!({
            "approval_capability": "can_post_journals",
            "created_in_status": status_raw,
            "human_approval_required": true,
        });

        db::query!(
            "INSERT INTO business_rules (
                 id, workspace_id, owner_user_id, status, rule_origin, priority, provenance_summary,
                 creation_actor_type, creation_actor_user_id, agent_provenance, correlation_id
             ) VALUES (
                 {rule_id}, {workspace_id}, {owner_user_id}, {status_raw}, {origin}, {priority}, {provenance},
                 {actor_type}, {actor_user_id}, {agent}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        insert_version(
            workspace_id,
            rule_id,
            version_id,
            1,
            &canonical_ast,
            &canonical_hash,
            input.origin,
            priority,
            approval_metadata,
            input.agent_provenance.as_ref(),
            actor,
        )
        .await?;
        insert_event(
            workspace_id,
            rule_id,
            Some(version_id),
            actor,
            "business_rule.created",
            None,
            Some(status_raw),
            None,
            json!({"version_number": 1, "canonical_sha256": canonical_hash}),
        )
        .await?;

        let outcome = BusinessRuleOutcome {
            rule_id,
            version_id,
            version_number: 1,
            status: status_raw.to_owned(),
            canonical_sha256: canonical_hash,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            Some(rule_id),
            "create",
            &input.idempotency_key,
            &canonical_request,
            &rule_outcome_json(&outcome),
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`.
    pub async fn edit(
        input: EditBusinessRuleInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<BusinessRuleOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        validate_provenance_summary(&input.provenance_summary)?;
        let workspace_id = input.workspace_id;
        lock_workspace_for_rule_write(workspace_id).await?;
        let rule = lock_rule(workspace_id, input.rule_id).await?;
        let origin = parse_origin(&rule.rule_origin)?;
        let parsed = parse_rule_ast(&input.ast, origin, input.priority)?;
        let canonical_request = canonical_edit_request(&input, &parsed)?;
        lock_operation(workspace_id, "edit", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "edit", &input.idempotency_key).await? {
            return replay_rule_or_conflict(existing, &canonical_request);
        }
        require_user_capability(
            &actor,
            role,
            WorkspaceRole::can_draft_journals,
            "edit business rule drafts",
        )?;

        let status = BusinessRuleStatus::parse(&rule.status)?;
        if let Some(revision_status) = rule.revision_status.as_deref() {
            let revision_status = BusinessRuleStatus::parse(revision_status)?;
            if !matches!(
                revision_status,
                BusinessRuleStatus::Draft | BusinessRuleStatus::Rejected
            ) {
                return Err(laravel::Error::msg(format!(
                    "business_rule_revision_in_flight: {} revision must be rejected, disabled, or enabled before another edit",
                    revision_status.as_str()
                )));
            }
        } else if !matches!(
            status,
            BusinessRuleStatus::Draft
                | BusinessRuleStatus::Suggested
                | BusinessRuleStatus::Rejected
                | BusinessRuleStatus::Approved
                | BusinessRuleStatus::Enabled
                | BusinessRuleStatus::Disabled
        ) {
            return Err(laravel::Error::msg(format!(
                "business_rule_not_editable: {} rules cannot be edited in place or forked directly",
                rule.status
            )));
        }

        let version_number: i32 = db::query!(
            "SELECT COALESCE(MAX(version_number), 0) + 1
             FROM business_rule_versions
             WHERE workspace_id = {workspace_id} AND rule_id = {input.rule_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing business rule version count"))?;
        let version_id = str::uuid();
        let canonical_ast = parsed.canonical_ast_json().to_owned();
        let canonical_hash = parsed.canonical_sha256().to_owned();
        insert_version(
            workspace_id,
            input.rule_id,
            version_id,
            version_number,
            &canonical_ast,
            &canonical_hash,
            origin,
            input.priority,
            json!({
                "approval_capability": "can_post_journals",
                "created_in_status": "draft",
                "human_approval_required": true,
                "revision_of_status": status.as_str(),
            }),
            None,
            actor,
        )
        .await?;

        let priority = input.priority;
        let provenance = input.provenance_summary.clone();
        let parallel_revision = rule.revision_version_id.is_some()
            || matches!(
                status,
                BusinessRuleStatus::Approved | BusinessRuleStatus::Enabled | BusinessRuleStatus::Disabled
            );
        let revision_version_value = parallel_revision.then_some(version_id);
        let revision_status_value = parallel_revision.then_some(BusinessRuleStatus::Draft.as_str());
        let revision_status = BusinessRuleStatus::Draft.as_str();
        let logical_status = if matches!(status, BusinessRuleStatus::Suggested | BusinessRuleStatus::Rejected) {
            BusinessRuleStatus::Draft.as_str()
        } else {
            status.as_str()
        };
        db::query!(
            "UPDATE business_rules
             SET status = {logical_status}, revision_version_id = {revision_version_value}, revision_status = {revision_status_value},
                 priority = {priority}, provenance_summary = {provenance},
                 lifecycle_version = lifecycle_version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
        )
        .update()
        .await?;
        insert_event(
            workspace_id,
            input.rule_id,
            Some(version_id),
            actor,
            "business_rule.version_created",
            Some(status.as_str()),
            Some(revision_status),
            None,
            json!({
                "version_number": version_number,
                "canonical_sha256": canonical_hash,
                "revision_version_id": version_id,
                "base_status": status.as_str(),
            }),
        )
        .await?;
        let outcome = BusinessRuleOutcome {
            rule_id: input.rule_id,
            version_id,
            version_number,
            status: revision_status.to_owned(),
            canonical_sha256: canonical_hash,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            Some(input.rule_id),
            "edit",
            &input.idempotency_key,
            &canonical_request,
            &rule_outcome_json(&outcome),
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`.
    pub async fn transition(
        input: TransitionBusinessRuleInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<BusinessRuleOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        validate_transition_reason(input.reason.as_deref())?;
        let canonical_request = canonical_transition_request(&input)?;
        let workspace_id = input.workspace_id;
        lock_operation(workspace_id, "transition", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "transition", &input.idempotency_key).await? {
            return replay_rule_or_conflict(existing, &canonical_request);
        }
        if actor.actor_type != ActorType::User || actor.user_id.is_none() {
            return Err(laravel::Error::msg(
                "business_rule_transition_forbidden: lifecycle transitions require an explicit user actor",
            ));
        }

        lock_workspace_for_rule_write(workspace_id).await?;
        let rule = lock_rule(workspace_id, input.rule_id).await?;
        let revision_version_id = rule.revision_version_id;
        let current = if let Some(revision_status) = rule.revision_status.as_deref() {
            BusinessRuleStatus::parse(revision_status)?
        } else {
            BusinessRuleStatus::parse(&rule.status)?
        };
        let target = input.target_status;
        if !current.can_transition_to(target) {
            return Err(laravel::Error::msg(format!(
                "business_rule_invalid_transition: {} cannot transition to {}",
                current.as_str(),
                target.as_str()
            )));
        }
        if requires_post_capability(current, target) {
            require_user_capability(
                &actor,
                role,
                WorkspaceRole::can_post_journals,
                "submit, approve, enable, disable, supersede, or reject business rules",
            )?;
        } else {
            require_user_capability(
                &actor,
                role,
                WorkspaceRole::can_draft_journals,
                "advance business rule drafts",
            )?;
        }

        let latest = latest_version(workspace_id, input.rule_id).await?;
        let authoritative_base_version_id = if rule.status == BusinessRuleStatus::Enabled.as_str() {
            rule.current_enabled_version_id.or(rule.approved_version_id)
        } else {
            rule.approved_version_id
        };
        let transition_version = if let Some(version_id) = revision_version_id {
            version_by_id(workspace_id, input.rule_id, version_id).await?
        } else if let Some(version_id) = authoritative_base_version_id {
            version_by_id(workspace_id, input.rule_id, version_id).await?
        } else {
            latest.clone()
        };
        let mut approved_version_id = rule.approved_version_id;
        let mut approved_by = rule.approved_by;
        let mut approved_now = false;
        let mut approval_subject_version_id = None;
        if target == BusinessRuleStatus::Approved {
            validate_rule_version_targets(workspace_id, transition_version.id).await?;
            let user_id = actor.user_id.expect("user actor checked");
            approval_subject_version_id = Some(transition_version.id);
            if revision_version_id.is_none() {
                approved_version_id = Some(transition_version.id);
                approved_by = Some(user_id);
                approved_now = true;
            }
            insert_approval(
                workspace_id,
                input.rule_id,
                transition_version.id,
                user_id,
                actor.correlation_id,
            )
            .await?;
        }
        let enabled_version = if target == BusinessRuleStatus::Enabled {
            let version_id = if revision_version_id.is_some() {
                transition_version.id
            } else {
                approved_version_id
                    .or(rule.approved_version_id)
                    .ok_or_else(|| laravel::Error::msg("business rule cannot enable without an approved version"))?
            };
            validate_rule_version_targets(workspace_id, version_id).await?;
            Some(version_id)
        } else {
            None
        };

        let target_raw = target.as_str();
        let reason = input.reason.clone();
        if revision_version_id.is_some() {
            if target == BusinessRuleStatus::Enabled {
                let enabled_id = enabled_version.expect("enabled target computed");
                db::query!(
                    "UPDATE business_rules
                     SET status = 'enabled', current_enabled_version_id = {enabled_id},
                         approved_version_id = {enabled_id},
                         approved_by = (
                             SELECT approved_by FROM business_rule_version_approvals
                             WHERE workspace_id = {workspace_id} AND rule_id = {input.rule_id}
                               AND rule_version_id = {enabled_id}
                         ),
                         approved_at = (
                             SELECT approved_at FROM business_rule_version_approvals
                             WHERE workspace_id = {workspace_id} AND rule_id = {input.rule_id}
                               AND rule_version_id = {enabled_id}
                         ),
                         revision_version_id = NULL, revision_status = NULL,
                         lifecycle_version = lifecycle_version + 1, updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
                )
                .update()
                .await?;
            } else {
                let logical_status = if matches!(rule.status.as_str(), "approved" | "enabled" | "disabled") {
                    rule.status.as_str()
                } else {
                    target_raw
                };
                if matches!(target, BusinessRuleStatus::Rejected | BusinessRuleStatus::Superseded) {
                    db::query!(
                        "UPDATE business_rules
                         SET status = {logical_status}, revision_version_id = NULL, revision_status = NULL,
                             lifecycle_version = lifecycle_version + 1, updated_at = now()
                         WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
                    )
                    .update()
                    .await?;
                } else {
                    db::query!(
                        "UPDATE business_rules
                         SET status = {logical_status}, revision_status = {target_raw},
                             lifecycle_version = lifecycle_version + 1, updated_at = now()
                         WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
                    )
                    .update()
                    .await?;
                }
            }
        } else if approved_now {
            db::query!(
                "UPDATE business_rules
                 SET status = {target_raw}, current_enabled_version_id = {enabled_version},
                     approved_version_id = {approved_version_id}, approved_by = {approved_by}, approved_at = now(),
                     lifecycle_version = lifecycle_version + 1, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
            )
            .update()
            .await?;
        } else {
            db::query!(
                "UPDATE business_rules
                 SET status = {target_raw}, current_enabled_version_id = {enabled_version},
                     lifecycle_version = lifecycle_version + 1, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {input.rule_id}"
            )
            .update()
            .await?;
        }
        let logical_rule_disabled = target == BusinessRuleStatus::Disabled && revision_version_id.is_none();
        let rule_proposal_cancellation = if logical_rule_disabled {
            let cancellation = crate::rule_proposals::RuleProposalService::cancel_open_proposals_for_disabled_version(
                workspace_id,
                transition_version.id,
                actor,
            )
            .await?;
            json!({
                "cancelled_proposal_ids": cancellation.cancelled_proposal_ids,
                "skipped_closed_proposal_ids": cancellation.skipped_closed_proposal_ids,
                "cancelled_proposal_item_ids": cancellation.cancelled_proposal_item_ids,
                "skipped_mixed_proposal_item_ids": cancellation.skipped_mixed_proposal_item_ids,
            })
        } else {
            Value::Null
        };
        insert_event(
            workspace_id,
            input.rule_id,
            Some(transition_version.id),
            actor,
            "business_rule.status_changed",
            Some(current.as_str()),
            Some(target_raw),
            reason.as_deref(),
            json!({
                "approved_version_id": approval_subject_version_id.or(approved_version_id),
                "enabled_version_id": enabled_version,
                "revision_version_id": revision_version_id,
                "previous_enabled_version_id": rule.current_enabled_version_id,
                "rule_proposal_cancellation": rule_proposal_cancellation,
            }),
        )
        .await?;
        if target == BusinessRuleStatus::Enabled
            && revision_version_id.is_some()
            && let Some(previous_enabled_version_id) = rule.current_enabled_version_id
            && previous_enabled_version_id != transition_version.id
        {
            insert_event(
                workspace_id,
                input.rule_id,
                Some(previous_enabled_version_id),
                actor,
                "business_rule.version_superseded",
                Some("enabled"),
                Some("superseded"),
                reason.as_deref(),
                json!({
                    "superseded_by_version_id": transition_version.id,
                    "revision_version_id": revision_version_id,
                }),
            )
            .await?;
        }

        let outcome = BusinessRuleOutcome {
            rule_id: input.rule_id,
            version_id: enabled_version.unwrap_or(transition_version.id),
            version_number: transition_version.version_number,
            status: target_raw.to_owned(),
            canonical_sha256: transition_version.canonical_sha256,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            Some(input.rule_id),
            "transition",
            &input.idempotency_key,
            &canonical_request,
            &rule_outcome_json(&outcome),
        )
        .await?;
        Ok(outcome)
    }

    /// Creates an immutable reproducible simulation snapshot and immutable per-version/per-item
    /// evaluation records. Must run inside `with_workspace_context`.
    pub async fn simulate(
        input: NewRuleSimulationInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<RuleSimulationOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        validate_simulation_input(&input)?;
        let canonical_request = canonical_simulation_request(&input)?;
        let workspace_id = input.workspace_id;
        lock_operation(workspace_id, "simulate", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "simulate", &input.idempotency_key).await? {
            return replay_simulation_or_conflict(workspace_id, existing, &canonical_request).await;
        }
        require_user_capability(
            &actor,
            role,
            WorkspaceRole::can_draft_journals,
            "create rule simulations",
        )?;

        #[derive(db::FromRow)]
        struct VersionLifecycleRow {
            id: Uuid,
            status: String,
            current_enabled_version_id: Option<Uuid>,
        }
        let lifecycle_versions = sorted_ids(&input.rule_version_ids);
        let mut lifecycle_rows = Vec::new();
        for version_id in lifecycle_versions {
            let row: Option<VersionLifecycleRow> = db::query!(
                "SELECT rv.id, br.status, br.current_enabled_version_id
                 FROM business_rule_versions rv
                 JOIN business_rules br
                   ON br.workspace_id = rv.workspace_id AND br.id = rv.rule_id
                 WHERE rv.workspace_id = {workspace_id} AND rv.id = {version_id}"
            )
            .select_one_as()
            .await?;
            let Some(row) = row else {
                return Err(laravel::Error::msg("business rule version not found for simulation"));
            };
            lifecycle_rows.push(row);
        }
        let inert_version_count = lifecycle_rows
            .iter()
            .filter(|row| row.status != "enabled" || row.current_enabled_version_id != Some(row.id))
            .count();
        if inert_version_count > 0 && input.rule_version_ids.len() != 1 {
            return Err(laravel::Error::msg(
                "candidate or non-current rule versions may be simulated only as isolated single-version inert previews",
            ));
        }
        let inert_preview = inert_version_count > 0;

        let materialization = build_simulation_materialization(
            workspace_id,
            &input.rule_version_ids,
            &input.ingestion_item_ids,
            input.expires_in_seconds,
        )
        .await?;
        let mut rules = Vec::new();
        for version in &materialization.versions {
            let ast: Value = serde_json::from_str(&version.canonical_ast_json)
                .map_err(|_| laravel::Error::msg("stored canonical rule AST is invalid JSON"))?;
            rules.push(
                RuleVersion::from_json(&ast, parse_origin(&version.rule_origin)?, version.priority)
                    .map_err(|err| laravel::Error::msg(err.to_string()))?,
            );
        }
        let mut evaluator_rows = Vec::new();
        for row in &materialization.input_rows {
            let row_value = row
                .get("row")
                .ok_or_else(|| laravel::Error::msg("simulation input row missing evaluator row"))?;
            evaluator_rows
                .push(RuleRowInput::from_json(row_value).map_err(|err| laravel::Error::msg(err.to_string()))?);
        }
        let context = EvaluationContext::new(materialization.workspace_timezone.clone())
            .map_err(|err| laravel::Error::msg(err.to_string()))?;
        let batch =
            evaluate_rules(&rules, &evaluator_rows, &context).map_err(|err| laravel::Error::msg(err.to_string()))?;

        let simulation_id = str::uuid();
        let actor_type = actor.actor_type.as_str();
        let actor_user_id = actor.user_id;
        let correlation_id = actor.correlation_id;
        let input_rows_json = Value::Array(materialization.input_rows.clone());
        let rule_snapshots_json = Value::Array(materialization.rule_snapshots.clone());
        let target_snapshots_json = materialization.target_snapshots.clone();
        let canonical_snapshot_json = materialization.canonical_snapshot_json.clone();
        let snapshot_sha256 = materialization.snapshot_sha256.clone();
        let workspace_timezone = materialization.workspace_timezone.clone();
        let workspace_currency = materialization.workspace_currency.clone();
        let ttl = input.expires_in_seconds;
        db::query!(
            "INSERT INTO rule_simulations (
                 id, workspace_id, schema_version, evaluator_version, normalizer_version,
                 workspace_timezone, workspace_currency, canonical_snapshot_json, snapshot_sha256,
                 input_rows_json, rule_snapshots_json, target_snapshots_json, inert_preview, expires_at,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {simulation_id}, {workspace_id}, 1, 1, 1,
                 {workspace_timezone}, {workspace_currency}, {canonical_snapshot_json}, {snapshot_sha256},
                 {input_rows_json}, {rule_snapshots_json}, {target_snapshots_json}, {inert_preview},
                 clock_timestamp() + ({ttl} * INTERVAL '1 second'), {actor_type}, {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;

        let mut evaluation_count = 0i64;
        for version in &materialization.versions {
            for (row_index, row_evaluation) in batch.rows.iter().enumerate() {
                let item_id = materialization.item_ids[row_index];
                let output = evaluation_output_json(version, item_id, row_index, row_evaluation);
                let outcome = if row_evaluation.conflicts.iter().any(|conflict| {
                    conflict
                        .competing_rule_version_hashes
                        .iter()
                        .any(|hash| hash == &version.canonical_sha256)
                }) {
                    "conflict"
                } else if row_evaluation
                    .matched_rule_version_hashes
                    .iter()
                    .any(|hash| hash == &version.canonical_sha256)
                {
                    "match"
                } else {
                    "no_match"
                };
                let evaluation_id = str::uuid();
                let rule_version_id = version.id;
                db::query!(
                    "INSERT INTO rule_evaluations (
                         id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
                         outcome, output_json, schema_version, evaluator_version, normalizer_version
                     ) VALUES (
                         {evaluation_id}, {workspace_id}, {simulation_id}, {rule_version_id}, {item_id},
                         {outcome}, {output}, 1, 1, 1
                     )"
                )
                .insert()
                .await?;
                evaluation_count += 1;
            }
        }

        let outcome = RuleSimulationOutcome {
            simulation_id,
            snapshot_sha256: materialization.snapshot_sha256,
            evaluation_count,
            inert_preview,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            None,
            "simulate",
            &input.idempotency_key,
            &canonical_request,
            &simulation_outcome_json(&outcome),
        )
        .await?;
        Ok(outcome)
    }

    /// Reports whether an immutable simulation is expired, stale because live item/target
    /// state diverged from the materialized snapshot, or still fresh.
    pub async fn simulation_freshness(workspace_id: Uuid, simulation_id: Uuid) -> laravel::Result<SimulationFreshness> {
        let simulation: Option<RuleSimulation> =
            db::query!("SELECT * FROM rule_simulations WHERE workspace_id = {workspace_id} AND id = {simulation_id}")
                .select_one_as()
                .await?;
        let Some(simulation) = simulation else {
            return Err(laravel::Error::msg("rule simulation not found"));
        };
        let expired: bool = db::query!(
            "SELECT (expires_at <= clock_timestamp()) FROM rule_simulations
             WHERE workspace_id = {workspace_id} AND id = {simulation_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing rule simulation expiry"))?;
        if expired {
            return Ok(SimulationFreshness::Expired);
        }

        let rows = simulation
            .input_rows_json
            .as_array()
            .ok_or_else(|| laravel::Error::msg("simulation input rows must be an array"))?;
        for stored in rows {
            let item_id = json_uuid(stored.get("ingestion_item_id"), "ingestion_item_id")?;
            let Some(current) = load_simulation_item_row(workspace_id, item_id).await? else {
                return Ok(SimulationFreshness::Stale);
            };
            if &simulation_input_row_json(&current) != stored {
                return Ok(SimulationFreshness::Stale);
            }
        }

        let targets = simulation
            .target_snapshots_json
            .as_object()
            .ok_or_else(|| laravel::Error::msg("simulation target snapshots must be an object"))?;
        for stored in json_array(targets.get("accounts"), "accounts")? {
            let id = json_uuid(stored.get("account_id"), "account_id")?;
            if &snapshot_rule_account(workspace_id, id).await? != stored {
                return Ok(SimulationFreshness::Stale);
            }
        }
        for stored in json_array(targets.get("parties"), "parties")? {
            let id = json_uuid(stored.get("party_id"), "party_id")?;
            if &snapshot_rule_party(workspace_id, id).await? != stored {
                return Ok(SimulationFreshness::Stale);
            }
        }
        for stored in json_array(targets.get("financial_accounts"), "financial_accounts")? {
            let id = json_uuid(stored.get("financial_account_id"), "financial_account_id")?;
            if &snapshot_rule_financial_account(workspace_id, id).await?.0 != stored {
                return Ok(SimulationFreshness::Stale);
            }
        }
        Ok(SimulationFreshness::Fresh)
    }
}

fn validate_create_actor(
    input: &NewBusinessRuleInput,
    actor: &IngestionActor,
    role: WorkspaceRole,
) -> laravel::Result<()> {
    if actor.actor_type == ActorType::User {
        require_user_capability(
            actor,
            role,
            WorkspaceRole::can_draft_journals,
            "create business rule drafts",
        )?;
        if !matches!(
            input.initial_status,
            BusinessRuleStatus::Learned | BusinessRuleStatus::Suggested | BusinessRuleStatus::Draft
        ) {
            return Err(laravel::Error::msg(
                "business_rule_invalid_initial_status: new rules must start learned, suggested, or draft",
            ));
        }
    } else {
        if input.initial_status != BusinessRuleStatus::Learned {
            return Err(laravel::Error::msg(
                "business_rule_agent_inert: non-user-created rules must start learned",
            ));
        }
        if actor.actor_type == ActorType::Agent && input.agent_provenance.is_none() {
            return Err(laravel::Error::msg(
                "agent-created business rules require agent provenance",
            ));
        }
    }
    Ok(())
}

fn requires_post_capability(current: BusinessRuleStatus, target: BusinessRuleStatus) -> bool {
    matches!(
        (current, target),
        (BusinessRuleStatus::Draft, BusinessRuleStatus::PendingApproval)
            | (BusinessRuleStatus::PendingApproval, BusinessRuleStatus::Approved)
            | (BusinessRuleStatus::PendingApproval, BusinessRuleStatus::Rejected)
            | (BusinessRuleStatus::Approved, BusinessRuleStatus::Enabled)
            | (BusinessRuleStatus::Approved, BusinessRuleStatus::Disabled)
            | (BusinessRuleStatus::Enabled, BusinessRuleStatus::Disabled)
            | (BusinessRuleStatus::Enabled, BusinessRuleStatus::Superseded)
            | (BusinessRuleStatus::Disabled, BusinessRuleStatus::Enabled)
            | (BusinessRuleStatus::Disabled, BusinessRuleStatus::Superseded)
    ) || target == BusinessRuleStatus::Rejected
}

fn require_user_capability(
    actor: &IngestionActor,
    role: WorkspaceRole,
    capability: fn(WorkspaceRole) -> bool,
    action: &str,
) -> laravel::Result<()> {
    if actor.actor_type != ActorType::User || actor.user_id.is_none() || !capability(role) {
        return Err(laravel::Error::msg(format!(
            "business_rule_forbidden: current workspace role cannot {action}"
        )));
    }
    Ok(())
}

fn validate_simulation_input(input: &NewRuleSimulationInput) -> laravel::Result<()> {
    if input.rule_version_ids.is_empty() {
        return Err(laravel::Error::msg(
            "rule simulation requires at least one rule version",
        ));
    }
    if input.ingestion_item_ids.is_empty() {
        return Err(laravel::Error::msg(
            "rule simulation requires at least one ingestion item",
        ));
    }
    if input.rule_version_ids.len() > MAX_SIMULATION_RULE_VERSIONS {
        return Err(laravel::Error::msg("rule simulation exceeds maximum rule versions"));
    }
    if input.ingestion_item_ids.len() > MAX_SIMULATION_INPUT_ROWS {
        return Err(laravel::Error::msg("rule simulation exceeds maximum input rows"));
    }
    if input.expires_in_seconds <= 0 || input.expires_in_seconds > MAX_SIMULATION_TTL_SECONDS {
        return Err(laravel::Error::msg(
            "rule simulation expiry must be positive and at most 86400 seconds",
        ));
    }
    if input.rule_version_ids.iter().collect::<BTreeSet<_>>().len() != input.rule_version_ids.len()
        || input.ingestion_item_ids.iter().collect::<BTreeSet<_>>().len() != input.ingestion_item_ids.len()
    {
        return Err(laravel::Error::msg("rule simulation IDs must be unique"));
    }
    Ok(())
}

fn sorted_ids(ids: &[Uuid]) -> Vec<Uuid> {
    ids.iter().copied().collect::<BTreeSet<_>>().into_iter().collect()
}

fn canonical_simulation_request(input: &NewRuleSimulationInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "expires_in_seconds": input.expires_in_seconds,
        "ingestion_item_ids": sorted_ids(&input.ingestion_item_ids),
        "operation": "simulate",
        "rule_version_ids": sorted_ids(&input.rule_version_ids),
        "schema_version": "books.business_rule.simulate.v1",
    }))
}

fn canonical_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn simulation_snapshot_hash(canonical_snapshot_json: &str) -> String {
    let mut bytes = Vec::with_capacity(SIMULATION_HASH_DOMAIN.len() + canonical_snapshot_json.len());
    bytes.extend_from_slice(SIMULATION_HASH_DOMAIN.as_bytes());
    bytes.extend_from_slice(canonical_snapshot_json.as_bytes());
    canonical_hash(&bytes)
}

#[derive(Debug)]
struct SimulationMaterialization {
    versions: Vec<BusinessRuleVersion>,
    item_ids: Vec<Uuid>,
    input_rows: Vec<Value>,
    rule_snapshots: Vec<Value>,
    target_snapshots: Value,
    canonical_snapshot_json: String,
    snapshot_sha256: String,
    workspace_timezone: String,
    workspace_currency: String,
}

#[derive(db::FromRow)]
struct SimulationItemRow {
    id: Uuid,
    version: i32,
    transaction_date: Date,
    description_normalized: String,
    reference_normalized: Option<String>,
    strong_reference: Option<String>,
    amount: Decimal,
    currency_code: String,
    direction: String,
    source_channel: String,
    target_kind: String,
    financial_account_id: Option<Uuid>,
    envelope_version: i32,
}

async fn build_simulation_materialization(
    workspace_id: Uuid,
    rule_version_ids: &[Uuid],
    ingestion_item_ids: &[Uuid],
    expires_in_seconds: i64,
) -> laravel::Result<SimulationMaterialization> {
    crate::lock_order::lock_workspace_no_key_update(workspace_id).await?;
    let workspace: Option<Workspace> = db::query!("SELECT * FROM workspaces WHERE id = {workspace_id}")
        .select_one_as()
        .await?;
    let workspace = workspace.ok_or_else(|| laravel::Error::msg("workspace not found"))?;
    let rule_ids = sorted_ids(rule_version_ids);
    let item_ids = sorted_ids(ingestion_item_ids);

    let mut versions = Vec::new();
    let mut rule_snapshots = Vec::new();
    let mut parent_rule_ids = BTreeSet::new();
    for version_id in &rule_ids {
        let version: Option<BusinessRuleVersion> = db::query!(
            "SELECT * FROM business_rule_versions
             WHERE workspace_id = {workspace_id} AND id = {version_id}"
        )
        .select_one_as()
        .await?;
        let Some(version) = version else {
            return Err(laravel::Error::msg(format!(
                "business rule version {version_id} not found for simulation"
            )));
        };
        parent_rule_ids.insert(version.rule_id);
        rule_snapshots.push(json!({
            "canonical_ast_json": version.canonical_ast_json,
            "canonical_sha256": version.canonical_sha256,
            "priority": version.priority,
            "rule_id": version.rule_id,
            "rule_origin": version.rule_origin,
            "rule_version_id": version.id,
            "version_number": version.version_number,
        }));
        versions.push(version);
    }

    for rule_id in parent_rule_ids {
        db::query!(
            "SELECT id FROM business_rules
             WHERE workspace_id = {workspace_id} AND id = {rule_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }

    // Static simulation lock protocol: workspace mutex, business-rule UUIDs, envelope UUIDs,
    // item UUIDs, financial-account UUIDs, account UUIDs, then party UUIDs. This nests the
    // envelope-before-items correction path and the proposal items-before-targets
    // path without reversing either one.
    let mut envelope_ids = BTreeSet::new();
    for item_id in &item_ids {
        let envelope_id: Option<Uuid> = db::query!(
            "SELECT envelope_id FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .scalar()
        .await?;
        let Some(envelope_id) = envelope_id else {
            return Err(laravel::Error::msg(format!(
                "ingestion item {item_id} not found for simulation"
            )));
        };
        envelope_ids.insert(envelope_id);
    }
    for envelope_id in envelope_ids {
        db::query!(
            "SELECT id FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    crate::ingestion::lock_items_in_canonical_order(workspace_id, item_ids.iter().copied()).await?;

    let mut input_rows = Vec::new();
    for item_id in &item_ids {
        let Some(row) = load_simulation_item_row(workspace_id, *item_id).await? else {
            return Err(laravel::Error::msg(format!(
                "ingestion item {item_id} not found for simulation"
            )));
        };
        input_rows.push(simulation_input_row_json(&row));
    }

    let mut account_ids = BTreeSet::new();
    let mut party_ids = BTreeSet::new();
    let mut financial_account_ids = BTreeSet::new();
    let mut tags = BTreeSet::new();
    for version in &versions {
        collect_action_references(version, &mut account_ids, &mut party_ids, &mut tags)?;
    }
    for row in &input_rows {
        if let Some(value) = row.get("row").and_then(|row| row.get("financial_account_id"))
            && !value.is_null()
        {
            financial_account_ids.insert(json_uuid(Some(value), "financial_account_id")?);
        }
    }

    for financial_account_id in financial_account_ids.iter().copied().collect::<Vec<_>>() {
        db::query!(
            "SELECT id FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    let mut financial_snapshots = Vec::new();
    for financial_account_id in financial_account_ids {
        let (snapshot, underlying_account_id) =
            snapshot_rule_financial_account(workspace_id, financial_account_id).await?;
        if let Some(account_id) = underlying_account_id {
            account_ids.insert(account_id);
        }
        financial_snapshots.push(snapshot);
    }
    for account_id in account_ids.iter().copied().collect::<Vec<_>>() {
        db::query!(
            "SELECT id FROM accounts
             WHERE workspace_id = {workspace_id} AND id = {account_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    for party_id in party_ids.iter().copied().collect::<Vec<_>>() {
        db::query!(
            "SELECT id FROM parties
             WHERE workspace_id = {workspace_id} AND id = {party_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    let mut account_snapshots = Vec::new();
    for account_id in account_ids {
        account_snapshots.push(snapshot_rule_account(workspace_id, account_id).await?);
    }
    let mut party_snapshots = Vec::new();
    for party_id in party_ids {
        party_snapshots.push(snapshot_rule_party(workspace_id, party_id).await?);
    }
    let target_snapshots = json!({
        "accounts": account_snapshots,
        "financial_accounts": financial_snapshots,
        "parties": party_snapshots,
        "tags": tags.into_iter().collect::<Vec<_>>(),
    });
    let canonical_snapshot_json = canonical_json(&json!({
        "evaluator_version": 1,
        "expires_in_seconds": expires_in_seconds,
        "input_rows": input_rows,
        "normalizer_version": 1,
        "rule_versions": rule_snapshots,
        "schema_version": 1,
        "snapshot_schema_version": "books.rules.simulation_snapshot.v1",
        "target_snapshots": target_snapshots,
        "workspace_currency": workspace.functional_currency,
        "workspace_id": workspace_id,
        "workspace_timezone": workspace.timezone,
    }))?;
    let snapshot_sha256 = simulation_snapshot_hash(&canonical_snapshot_json);
    Ok(SimulationMaterialization {
        versions,
        item_ids,
        input_rows,
        rule_snapshots,
        target_snapshots,
        canonical_snapshot_json,
        snapshot_sha256,
        workspace_timezone: workspace.timezone,
        workspace_currency: workspace.functional_currency,
    })
}

async fn load_simulation_item_row(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<Option<SimulationItemRow>> {
    db::query!(
        "SELECT i.id, i.version, i.transaction_date, i.description_normalized, i.reference_normalized,
                i.strong_reference, i.amount, i.currency_code, i.direction,
                e.source_channel, e.target_kind, e.financial_account_id, e.envelope_version
         FROM ingestion_items i
         INNER JOIN ingestion_envelopes e
           ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
         WHERE i.workspace_id = {workspace_id} AND i.id = {item_id}"
    )
    .select_one_as()
    .await
}

fn simulation_input_row_json(row: &SimulationItemRow) -> Value {
    json!({
        "envelope_version": row.envelope_version,
        "ingestion_item_id": row.id,
        "item_version": row.version,
        "row": {
            "amount": row.amount.normalized().to_string(),
            "currency_code": row.currency_code,
            "description_normalized": row.description_normalized,
            "direction": row.direction,
            "financial_account_id": row.financial_account_id,
            "reference_normalized": row.reference_normalized,
            "source_channel": row.source_channel,
            "strong_reference": row.strong_reference,
            "target_kind": row.target_kind,
            "transaction_date": row.transaction_date.to_string(),
        },
    })
}

async fn validate_rule_version_targets(workspace_id: Uuid, version_id: Uuid) -> laravel::Result<()> {
    let version: Option<BusinessRuleVersion> =
        db::query!("SELECT * FROM business_rule_versions WHERE workspace_id = {workspace_id} AND id = {version_id}")
            .select_one_as()
            .await?;
    let version =
        version.ok_or_else(|| laravel::Error::msg("business rule version not found for target validation"))?;
    let mut account_ids = BTreeSet::new();
    let mut party_ids = BTreeSet::new();
    let mut tags = BTreeSet::new();
    collect_action_references(&version, &mut account_ids, &mut party_ids, &mut tags)?;
    for account_id in account_ids {
        let valid: bool = db::query!(
            "SELECT is_active FROM accounts
             WHERE workspace_id = {workspace_id} AND id = {account_id}
             FOR UPDATE"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if !valid {
            return Err(laravel::Error::msg(format!(
                "business_rule_target_invalid: assign_category target account {account_id} must exist and be active/postable in the workspace"
            )));
        }
    }
    for party_id in party_ids {
        let valid: bool = db::query!(
            "SELECT is_active FROM parties
             WHERE workspace_id = {workspace_id} AND id = {party_id}
             FOR UPDATE"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if !valid {
            return Err(laravel::Error::msg(format!(
                "business_rule_target_invalid: assign_party target party {party_id} must exist and be active in the workspace"
            )));
        }
    }
    Ok(())
}

fn collect_action_references(
    version: &BusinessRuleVersion,
    account_ids: &mut BTreeSet<Uuid>,
    party_ids: &mut BTreeSet<Uuid>,
    tags: &mut BTreeSet<String>,
) -> laravel::Result<()> {
    let ast: Value = serde_json::from_str(&version.canonical_ast_json)
        .map_err(|_| laravel::Error::msg("stored canonical rule AST is invalid JSON"))?;
    let actions = ast
        .get("actions")
        .and_then(Value::as_array)
        .ok_or_else(|| laravel::Error::msg("stored canonical rule AST missing actions"))?;
    for action in actions {
        if let Some(value) = action.get("target_account_id") {
            account_ids.insert(json_uuid(Some(value), "target_account_id")?);
        }
        if let Some(value) = action.get("target_party_id") {
            party_ids.insert(json_uuid(Some(value), "target_party_id")?);
        }
        if let Some(values) = action.get("tags").and_then(Value::as_array) {
            for tag in values {
                let tag = tag
                    .as_str()
                    .ok_or_else(|| laravel::Error::msg("stored canonical rule tag must be a string"))?;
                tags.insert(tag.to_owned());
            }
        }
    }
    Ok(())
}

async fn snapshot_rule_account(workspace_id: Uuid, account_id: Uuid) -> laravel::Result<Value> {
    let account: Option<Account> =
        db::query!("SELECT * FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}")
            .select_one_as()
            .await?;
    Ok(account.map_or_else(
        || json!({"account_id": account_id, "is_active": false, "is_postable": false, "missing": true, "name": null}),
        |account| {
            json!({
                "account_id": account.id,
                "account_number": account.account_number,
                "account_type": account.account_type,
                "currency_code": account.currency_code,
                "is_active": account.is_active,
                "is_postable": account.is_active,
                "name": account.name,
                "normal_balance": account.normal_balance,
                "postable_representation": "accounts.is_active",
                "updated_at": account.updated_at.to_string(),
            })
        },
    ))
}

async fn snapshot_rule_party(workspace_id: Uuid, party_id: Uuid) -> laravel::Result<Value> {
    let party: Option<Party> =
        db::query!("SELECT * FROM parties WHERE workspace_id = {workspace_id} AND id = {party_id}")
            .select_one_as()
            .await?;
    Ok(party.map_or_else(
        || json!({"is_active": false, "missing": true, "name": null, "party_id": party_id}),
        |party| {
            json!({
                "is_active": party.is_active,
                "name": party.name,
                "party_id": party.id,
                "party_type": party.party_type,
                "updated_at": party.updated_at.to_string(),
            })
        },
    ))
}

async fn snapshot_rule_financial_account(
    workspace_id: Uuid,
    financial_account_id: Uuid,
) -> laravel::Result<(Value, Option<Uuid>)> {
    let account: Option<FinancialAccount> = db::query!(
        "SELECT * FROM financial_accounts WHERE workspace_id = {workspace_id} AND id = {financial_account_id}"
    )
    .select_one_as()
    .await?;
    Ok(account.map_or_else(
        || {
            (
                json!({
                    "financial_account_id": financial_account_id,
                    "is_active": false,
                    "missing": true,
                    "name": null,
                }),
                None,
            )
        },
        |account| {
            (
                json!({
                    "account_id": account.account_id,
                    "account_kind": account.account_kind,
                    "currency_code": account.currency_code,
                    "financial_account_id": account.id,
                    "institution_name": account.institution_name,
                    "is_active": account.is_active,
                    "name": account.name,
                    "updated_at": account.updated_at.to_string(),
                }),
                Some(account.account_id),
            )
        },
    ))
}

fn json_uuid(value: Option<&Value>, field: &str) -> laravel::Result<Uuid> {
    value
        .and_then(Value::as_str)
        .ok_or_else(|| laravel::Error::msg(format!("simulation snapshot missing {field}")))
        .and_then(|raw| {
            Uuid::parse_str(raw).map_err(|_| laravel::Error::msg(format!("invalid {field} in simulation snapshot")))
        })
}

fn json_array<'a>(value: Option<&'a Value>, field: &str) -> laravel::Result<&'a Vec<Value>> {
    value
        .and_then(Value::as_array)
        .ok_or_else(|| laravel::Error::msg(format!("simulation target snapshots missing {field}")))
}

fn evaluation_output_json(
    version: &BusinessRuleVersion,
    item_id: Uuid,
    row_index: usize,
    row: &RowEvaluation,
) -> Value {
    let hash = &version.canonical_sha256;
    let candidates = row
        .action_candidates
        .iter()
        .filter(|candidate| candidate.rule_version_hash == *hash)
        .map(action_candidate_json)
        .collect::<Vec<_>>();
    let effects = row
        .effects
        .iter()
        .filter(|effect| effect.rule_version_hashes.iter().any(|candidate| candidate == hash))
        .map(output_effect_json)
        .collect::<Vec<_>>();
    let conflicts = row
        .conflicts
        .iter()
        .filter(|conflict| {
            conflict
                .competing_rule_version_hashes
                .iter()
                .any(|candidate| candidate == hash)
        })
        .map(|conflict| {
            json!({
                "action_family": conflict.action_family.as_str(),
                "competing_rule_version_hashes": conflict.competing_rule_version_hashes,
                "competing_targets": conflict.competing_targets,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "action_candidates": candidates,
        "conflicts": conflicts,
        "effects": effects,
        "ingestion_item_id": item_id,
        "matched": row.matched_rule_version_hashes.iter().any(|candidate| candidate == hash),
        "matched_rule_version_hashes": row.matched_rule_version_hashes,
        "row_index": row_index,
        "rule_version_hash": hash,
    })
}

fn action_candidate_json(candidate: &crate::rules::ActionCandidate) -> Value {
    json!({
        "action_family": candidate.action_family.as_str(),
        "canonical_target_key": candidate.canonical_target_key,
        "rule_version_hash": candidate.rule_version_hash,
        "tags": candidate.tags,
        "target_account_id": candidate.target_account_id,
        "target_party_id": candidate.target_party_id,
        "target_review_state": candidate.target_review_state.map(ReviewRoute::as_str),
    })
}

fn output_effect_json(effect: &OutputEffect) -> Value {
    json!({
        "action_family": effect.action_family.as_str(),
        "canonical_target_key": effect.canonical_target_key,
        "rule_version_hashes": effect.rule_version_hashes,
        "tags": effect.tags,
        "target_account_id": effect.target_account_id,
        "target_party_id": effect.target_party_id,
        "target_review_state": effect.target_review_state.map(ReviewRoute::as_str),
    })
}

fn simulation_outcome_json(outcome: &RuleSimulationOutcome) -> Value {
    json!({
        "evaluation_count": outcome.evaluation_count,
        "inert_preview": outcome.inert_preview,
        "simulation_id": outcome.simulation_id,
        "snapshot_sha256": outcome.snapshot_sha256,
    })
}

async fn replay_simulation_or_conflict(
    workspace_id: Uuid,
    existing: OperationRow,
    canonical_request: &str,
) -> laravel::Result<RuleSimulationOutcome> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "business_rule_idempotency_conflict: idempotency key was already used with a different request",
        ));
    }
    let mut outcome = parse_simulation_outcome(&existing.result_json)?;
    if existing.result_json.get("inert_preview").is_none() {
        let simulation_id = outcome.simulation_id;
        outcome.inert_preview = db::query!(
            "SELECT inert_preview FROM rule_simulations WHERE workspace_id = {workspace_id} AND id = {simulation_id}"
        )
        .scalar()
        .await?
        .unwrap_or(false);
    }
    outcome.idempotent_replay = true;
    Ok(outcome)
}

fn parse_simulation_outcome(value: &Value) -> laravel::Result<RuleSimulationOutcome> {
    let string = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| laravel::Error::msg(format!("business rule simulation result missing {field}")))
    };
    Ok(RuleSimulationOutcome {
        simulation_id: Uuid::parse_str(&string("simulation_id")?)
            .map_err(|_| laravel::Error::msg("invalid simulation_id in simulation result"))?,
        snapshot_sha256: string("snapshot_sha256")?,
        evaluation_count: value
            .get("evaluation_count")
            .and_then(Value::as_i64)
            .ok_or_else(|| laravel::Error::msg("business rule simulation result missing evaluation_count"))?,
        inert_preview: value.get("inert_preview").and_then(Value::as_bool).unwrap_or(false),
        idempotent_replay: false,
    })
}

fn parse_rule_ast(ast: &Value, origin: RuleOrigin, priority: i64) -> laravel::Result<RuleVersion> {
    RuleVersion::from_json(ast, origin, priority).map_err(|err| laravel::Error::msg(err.to_string()))
}

fn rule_origin_str(origin: RuleOrigin) -> &'static str {
    match origin {
        RuleOrigin::Workspace => "workspace",
        RuleOrigin::Template => "template",
        RuleOrigin::Imported => "imported",
    }
}

fn parse_origin(raw: &str) -> laravel::Result<RuleOrigin> {
    RuleOrigin::parse(raw).map_err(|err| laravel::Error::msg(err.to_string()))
}

fn canonical_create_request(input: &NewBusinessRuleInput, parsed: &RuleVersion) -> laravel::Result<String> {
    canonical_json(&json!({
        "ast": parsed.canonical_ast_json(),
        "initial_status": input.initial_status.as_str(),
        "operation": "create",
        "origin": rule_origin_str(input.origin),
        "owner_user_id": input.owner_user_id,
        "priority": input.priority,
        "provenance": {
            "agent": input.agent_provenance.as_ref().map(agent_provenance_json),
            "summary": input.provenance_summary,
        },
        "schema_version": "books.business_rule.create.v1",
    }))
}

fn canonical_edit_request(input: &EditBusinessRuleInput, parsed: &RuleVersion) -> laravel::Result<String> {
    canonical_json(&json!({
        "ast": parsed.canonical_ast_json(),
        "operation": "edit",
        "priority": input.priority,
        "provenance_summary": input.provenance_summary,
        "rule_id": input.rule_id,
        "schema_version": "books.business_rule.edit.v1",
    }))
}

fn canonical_transition_request(input: &TransitionBusinessRuleInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "operation": "transition",
        "reason": input.reason,
        "rule_id": input.rule_id,
        "schema_version": "books.business_rule.transition.v1",
        "target_status": input.target_status.as_str(),
    }))
}

fn agent_provenance_json(agent: &AgentProvenance) -> Value {
    json!({
        "agent_name": agent.agent_name,
        "agent_version": agent.agent_version,
        "invocation_id": agent.invocation_id,
        "model_version": agent.model_version,
    })
}

fn validate_agent_provenance(agent: Option<&AgentProvenance>) -> laravel::Result<()> {
    let Some(agent) = agent else { return Ok(()) };
    for (field, value) in [
        ("agent_name", agent.agent_name.as_str()),
        ("agent_version", agent.agent_version.as_str()),
    ] {
        if value.trim().is_empty() || value.len() > MAX_AGENT_TEXT_BYTES {
            return Err(laravel::Error::msg(format!("invalid {field}")));
        }
    }
    Ok(())
}

fn validate_provenance_summary(value: &Value) -> laravel::Result<()> {
    if !value.is_object() {
        return Err(laravel::Error::msg(
            "business rule provenance_summary must be an object",
        ));
    }
    canonical_json(value)?;
    Ok(())
}

fn validate_transition_reason(reason: Option<&str>) -> laravel::Result<()> {
    if let Some(reason) = reason
        && reason.len() > 1024
    {
        return Err(laravel::Error::msg("business rule transition reason is too long"));
    }
    Ok(())
}

fn validate_idempotency_key(value: &str) -> laravel::Result<()> {
    if value.trim().is_empty() || value.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        Err(laravel::Error::msg("invalid business rule idempotency key"))
    } else {
        Ok(())
    }
}

async fn lock_workspace_for_rule_write(workspace_id: Uuid) -> laravel::Result<()> {
    crate::lock_order::lock_workspace_no_key_update(workspace_id).await?;
    Ok(())
}

async fn lock_rule(workspace_id: Uuid, rule_id: Uuid) -> laravel::Result<BusinessRule> {
    db::query!(
        "SELECT * FROM business_rules
         WHERE workspace_id = {workspace_id} AND id = {rule_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("business rule not found"))
}

async fn version_by_id(workspace_id: Uuid, rule_id: Uuid, version_id: Uuid) -> laravel::Result<BusinessRuleVersion> {
    db::query!(
        "SELECT * FROM business_rule_versions
         WHERE workspace_id = {workspace_id} AND rule_id = {rule_id} AND id = {version_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("business rule version not found"))
}

async fn latest_version(workspace_id: Uuid, rule_id: Uuid) -> laravel::Result<BusinessRuleVersion> {
    db::query!(
        "SELECT * FROM business_rule_versions
         WHERE workspace_id = {workspace_id} AND rule_id = {rule_id}
         ORDER BY version_number DESC, id DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("business rule has no versions"))
}

#[allow(clippy::too_many_arguments)]
async fn insert_version(
    workspace_id: Uuid,
    rule_id: Uuid,
    version_id: Uuid,
    version_number: i32,
    canonical_ast: &str,
    canonical_hash: &str,
    origin: RuleOrigin,
    priority: i64,
    approval_metadata: Value,
    agent_provenance: Option<&AgentProvenance>,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let origin = rule_origin_str(origin);
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    let agent = agent_provenance.map(agent_provenance_json);
    db::query!(
        "INSERT INTO business_rule_versions (
             id, workspace_id, rule_id, version_number, canonical_ast_json, canonical_sha256,
             schema_version, evaluator_version, normalizer_version, rule_origin, priority,
             approval_metadata, actor_type, actor_user_id, agent_provenance, correlation_id
         ) VALUES (
             {version_id}, {workspace_id}, {rule_id}, {version_number}, {canonical_ast}, {canonical_hash},
             1, 1, 1, {origin}, {priority},
             {approval_metadata}, {actor_type}, {actor_user_id}, {agent}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

async fn insert_approval(
    workspace_id: Uuid,
    rule_id: Uuid,
    version_id: Uuid,
    user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<()> {
    let id = str::uuid();
    let metadata = json!({"approval_capability": "can_post_journals", "explicit_user_action": true});
    db::query!(
        "INSERT INTO business_rule_version_approvals (
             id, workspace_id, rule_id, rule_version_id, approved_by, approval_metadata, correlation_id
         ) VALUES ({id}, {workspace_id}, {rule_id}, {version_id}, {user_id}, {metadata}, {correlation_id})"
    )
    .insert()
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_event(
    workspace_id: Uuid,
    rule_id: Uuid,
    version_id: Option<Uuid>,
    actor: IngestionActor,
    event_type: &str,
    previous_status: Option<&str>,
    next_status: Option<&str>,
    reason: Option<&str>,
    metadata: Value,
) -> laravel::Result<()> {
    let id = str::uuid();
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    db::query!(
        "INSERT INTO business_rule_events (
             id, workspace_id, rule_id, rule_version_id, actor_type, actor_user_id, event_type,
             previous_status, next_status, reason, metadata, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {rule_id}, {version_id}, {actor_type}, {actor_user_id}, {event_type},
             {previous_status}, {next_status}, {reason}, {metadata}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

async fn lock_operation(workspace_id: Uuid, operation: &str, key: &str) -> laravel::Result<()> {
    let lock_key = format!("business-rule-operation:{workspace_id}:{operation}:{key}");
    db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
        .statement()
        .await?;
    Ok(())
}

#[derive(db::FromRow)]
struct OperationRow {
    canonical_request_json: String,
    result_json: Value,
}

async fn find_operation(workspace_id: Uuid, operation: &str, key: &str) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        "SELECT canonical_request_json, result_json
         FROM business_rule_operation_idempotency
         WHERE workspace_id = {workspace_id} AND operation = {operation} AND idempotency_key = {key}"
    )
    .select_one_as()
    .await
}

async fn insert_operation(
    workspace_id: Uuid,
    rule_id: Option<Uuid>,
    operation: &str,
    key: &str,
    canonical_request: &str,
    result_json: &Value,
) -> laravel::Result<()> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO business_rule_operation_idempotency (
             id, workspace_id, rule_id, operation, idempotency_key, canonical_request_json, result_json
         ) VALUES ({id}, {workspace_id}, {rule_id}, {operation}, {key}, {canonical_request}, {result_json})"
    )
    .insert()
    .await?;
    Ok(())
}

fn replay_rule_or_conflict(existing: OperationRow, canonical_request: &str) -> laravel::Result<BusinessRuleOutcome> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "business_rule_idempotency_conflict: idempotency key was already used with a different request",
        ));
    }
    parse_rule_outcome(&existing.result_json).map(|mut outcome| {
        outcome.idempotent_replay = true;
        outcome
    })
}

fn rule_outcome_json(outcome: &BusinessRuleOutcome) -> Value {
    json!({
        "canonical_sha256": outcome.canonical_sha256,
        "rule_id": outcome.rule_id,
        "status": outcome.status,
        "version_id": outcome.version_id,
        "version_number": outcome.version_number,
    })
}

fn parse_rule_outcome(value: &Value) -> laravel::Result<BusinessRuleOutcome> {
    let string = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| laravel::Error::msg(format!("business rule operation result missing {field}")))
    };
    let uuid = |field: &str| {
        Uuid::parse_str(&string(field)?)
            .map_err(|_| laravel::Error::msg(format!("invalid {field} in business rule operation result")))
    };
    Ok(BusinessRuleOutcome {
        rule_id: uuid("rule_id")?,
        version_id: uuid("version_id")?,
        version_number: value
            .get("version_number")
            .and_then(Value::as_i64)
            .ok_or_else(|| laravel::Error::msg("business rule operation result missing version_number"))?
            as i32,
        status: string("status")?,
        canonical_sha256: string("canonical_sha256")?,
        idempotent_replay: false,
    })
}
