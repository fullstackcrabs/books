use std::collections::BTreeSet;
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ingestion::{
    ActorType, CommitState, IngestionActor, IngestionService, ReviewState, manual_csv::normalize_manual_csv_text,
};
use crate::models::{
    Account, IngestionItemStagingAssignment, Party, Proposal, ProposalItem, ProposalPayloadVersion, RuleProposalItem,
    WorkspaceRole,
};

pub const PROPOSAL_PAYLOAD_SCHEMA_VERSION: &str = "books.proposal.payload.v1";
pub const PROPOSAL_BASE_STATE_SCHEMA_VERSION: &str = "books.proposal.base_state.v2";
const LEGACY_PROPOSAL_BASE_STATE_SCHEMA_VERSION: &str = "books.proposal.base_state.v1";
pub const PROPOSAL_EVALUATOR_VERSION: &str = "books.staged-effects-evaluator.v1";
pub const PROPOSAL_NORMALIZER_VERSION: &str = "books.proposal-normalizer.v1";
pub const DEFAULT_PENDING_REVIEW_EXPIRY_MINUTES: i64 = 30;
pub const MAX_PROPOSAL_EFFECTS: usize = 1_000;
pub const MAX_SYNC_APPROVAL_ITEMS: usize = 100;
pub const MAX_APPROVAL_ITEMS: usize = 1_000;
pub const MAX_APPLY_ATTEMPTS: i32 = 3;
pub const APPLY_LEASE_SECONDS: i64 = 120;

const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
const MAX_AGENT_TEXT_BYTES: usize = 256;
const PAYLOAD_HASH_DOMAIN: &str = "books.proposal.payload.v1\0";
const BASE_STATE_HASH_DOMAIN: &str = "books.proposal.base_state.v2\0";
const APPROVAL_REQUEST_HASH_DOMAIN: &str = "books.proposal.approval_request.v1\0";
const RULE_EFFECT_PROVENANCE_HASH_DOMAIN: &str = "books.rule_effect_application.provenance.v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProposalActionFamily {
    AssignCategory,
    AssignParty,
    AddTag,
    RouteReview,
    JournalCommit,
    StatementCommit,
    ReconciliationMatch,
}

impl ProposalActionFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AssignCategory => "assign_category",
            Self::AssignParty => "assign_party",
            Self::AddTag => "add_tag",
            Self::RouteReview => "route_review",
            Self::JournalCommit => "journal_commit",
            Self::StatementCommit => "statement_commit",
            Self::ReconciliationMatch => "reconciliation_match",
        }
    }

    fn is_evaluable_in_pr6(self) -> bool {
        matches!(
            self,
            Self::AssignCategory | Self::AssignParty | Self::AddTag | Self::RouteReview
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewRoute {
    Unreviewed,
    NeedsReview,
    Ready,
}

impl ReviewRoute {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::NeedsReview => "needs_review",
            Self::Ready => "ready",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentProvenance {
    pub agent_name: String,
    pub agent_version: String,
    pub model_version: Option<String>,
    pub invocation_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct ProposalEffectInput {
    pub ingestion_item_id: Uuid,
    pub action_family: ProposalActionFamily,
    pub target_account_id: Option<Uuid>,
    pub target_party_id: Option<Uuid>,
    pub tags: Vec<String>,
    pub review_route: Option<ReviewRoute>,
}

#[derive(Debug, Clone)]
pub struct NewProposalInput {
    pub workspace_id: Uuid,
    pub proposal_type: String,
    pub idempotency_key: String,
    pub effects: Vec<ProposalEffectInput>,
    pub agent_provenance: Option<AgentProvenance>,
    pub rule_version_id: Option<Uuid>,
    pub simulation_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct ReviseProposalInput {
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub idempotency_key: String,
    pub effects: Vec<ProposalEffectInput>,
}

#[derive(Debug, Clone)]
pub struct SubmitProposalInput {
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub expected_payload_sha256: String,
    pub expected_base_state_sha256: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct ApprovalRequestInput {
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub payload_sha256: String,
    pub base_state_sha256: String,
    pub nonce: Uuid,
    pub selected_proposal_item_ids: Vec<Uuid>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalOutcome {
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub status: String,
    pub mode: String,
    pub apply_token: Option<Uuid>,
    pub selected_count: i64,
    pub applied_count: i64,
    pub skipped_already_applied_count: i64,
    pub validation_failed_count: i64,
    pub stale_count: i64,
    pub not_selected_count: i64,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyChunkOutcome {
    pub claimed: bool,
    pub complete: bool,
    pub processed_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalOperationOutcome {
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub version_number: i32,
    pub status: String,
    pub payload_sha256: String,
    pub base_state_sha256: String,
    pub nonce: Option<Uuid>,
    pub expires_at: Option<String>,
    pub idempotent_replay: bool,
}

pub struct ProposalService;

impl ProposalService {
    /// Must run inside `with_workspace_context`; idempotency and overlap fencing use transaction-scoped locks.
    pub async fn create_draft(
        input: NewProposalInput,
        actor: IngestionActor,
    ) -> laravel::Result<ProposalOperationOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        if input.proposal_type != "staged_row_effects" {
            return Err(laravel::Error::msg("unsupported proposal_type"));
        }
        validate_agent_provenance(input.agent_provenance.as_ref())?;
        validate_effect_shapes(&input.effects)?;
        let canonical_payload = canonical_payload_json(&input.proposal_type, &input.effects)?;
        let canonical_request = canonical_create_request(&input)?;
        let workspace_id = input.workspace_id;
        let operation_key = input.idempotency_key.clone();
        lock_operation(workspace_id, "create", &operation_key).await?;
        if let Some(existing) = find_operation(workspace_id, "create", &operation_key).await? {
            return replay_or_conflict(existing, &canonical_request);
        }

        validate_effect_targets(workspace_id, &input.effects).await?;
        let snapshot = snapshot_base_state_for_effects(workspace_id, &input.effects).await?;
        let payload_sha256 = proposal_payload_hash(&canonical_payload);
        let base_state_sha256 = proposal_base_state_hash(&snapshot.canonical_json);
        let proposal_id = str::uuid();
        let payload_version_id = str::uuid();
        let correlation_id = actor.correlation_id;
        let actor_type = actor.actor_type.as_str();
        let actor_user_id = actor.user_id;
        let agent_provenance = input.agent_provenance.as_ref().map(agent_provenance_json);
        let rule_version_id = input.rule_version_id;
        let simulation_id = input.simulation_id;
        let creation_key = operation_key.clone();
        let status = "draft";

        db::query!(
            "INSERT INTO proposals (
                 id, workspace_id, proposal_type, status, active_payload_version_id,
                 active_payload_sha256, base_state_sha256, creation_idempotency_key,
                 actor_type, actor_user_id, agent_provenance, rule_version_id, simulation_id, correlation_id
             ) VALUES (
                 {proposal_id}, {workspace_id}, 'staged_row_effects', {status}, {payload_version_id},
                 {payload_sha256}, {base_state_sha256}, {creation_key},
                 {actor_type}, {actor_user_id}, {agent_provenance}, {rule_version_id}, {simulation_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;

        insert_payload_version(NewPayloadVersion {
            workspace_id,
            proposal_id,
            payload_version_id,
            version_number: 1,
            canonical_payload: &canonical_payload,
            payload_sha256: &payload_sha256,
            canonical_base_state: &snapshot.canonical_json,
            base_state_sha256: &base_state_sha256,
            actor,
        })
        .await?;
        insert_proposal_items(workspace_id, proposal_id, payload_version_id, &input.effects).await?;
        seal_payload_version(workspace_id, payload_version_id).await?;
        insert_event(
            workspace_id,
            proposal_id,
            Some(payload_version_id),
            None,
            actor,
            "proposal.created",
            None,
            Some("draft"),
            None,
            json!({"version_number": 1}),
        )
        .await?;

        let outcome = ProposalOperationOutcome {
            proposal_id,
            payload_version_id,
            version_number: 1,
            status: "draft".into(),
            payload_sha256,
            base_state_sha256,
            nonce: None,
            expires_at: None,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            proposal_id,
            "create",
            &operation_key,
            &canonical_request,
            &outcome,
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`.
    pub async fn revise_draft(
        input: ReviseProposalInput,
        actor: IngestionActor,
    ) -> laravel::Result<ProposalOperationOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        validate_effect_shapes(&input.effects)?;
        let canonical_payload = canonical_payload_json("staged_row_effects", &input.effects)?;
        let canonical_request = canonical_revise_request(&input)?;
        let workspace_id = input.workspace_id;
        let proposal_id = input.proposal_id;
        lock_operation(workspace_id, "revise", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "revise", &input.idempotency_key).await? {
            return replay_or_conflict(existing, &canonical_request);
        }

        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "draft" {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: only draft proposals can be revised",
            ));
        }
        validate_effect_targets(workspace_id, &input.effects).await?;
        let snapshot = snapshot_base_state_for_effects(workspace_id, &input.effects).await?;
        let payload_sha256 = proposal_payload_hash(&canonical_payload);
        let base_state_sha256 = proposal_base_state_hash(&snapshot.canonical_json);
        let payload_version_id = str::uuid();
        let version_number: i32 = db::query!(
            "SELECT COALESCE(MAX(version_number), 0) + 1
             FROM proposal_payload_versions
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("failed to allocate proposal payload version"))?;

        insert_payload_version(NewPayloadVersion {
            workspace_id,
            proposal_id,
            payload_version_id,
            version_number,
            canonical_payload: &canonical_payload,
            payload_sha256: &payload_sha256,
            canonical_base_state: &snapshot.canonical_json,
            base_state_sha256: &base_state_sha256,
            actor,
        })
        .await?;
        db::query!(
            "UPDATE proposals
             SET active_payload_version_id = {payload_version_id},
                 active_payload_sha256 = {payload_sha256},
                 base_state_sha256 = {base_state_sha256},
                 updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'draft'"
        )
        .update()
        .await?;
        insert_proposal_items(workspace_id, proposal_id, payload_version_id, &input.effects).await?;
        seal_payload_version(workspace_id, payload_version_id).await?;
        insert_event(
            workspace_id,
            proposal_id,
            Some(payload_version_id),
            None,
            actor,
            "proposal.revised",
            Some("draft"),
            Some("draft"),
            None,
            json!({"version_number": version_number}),
        )
        .await?;

        let outcome = ProposalOperationOutcome {
            proposal_id,
            payload_version_id,
            version_number,
            status: "draft".into(),
            payload_sha256,
            base_state_sha256,
            nonce: None,
            expires_at: None,
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            proposal_id,
            "revise",
            &input.idempotency_key,
            &canonical_request,
            &outcome,
        )
        .await?;
        Ok(outcome)
    }

    /// Must run inside `with_workspace_context`; submission performs transaction-time overlap fencing.
    pub async fn submit(
        input: SubmitProposalInput,
        actor: IngestionActor,
    ) -> laravel::Result<ProposalOperationOutcome> {
        validate_idempotency_key(&input.idempotency_key)?;
        validate_sha256(&input.expected_payload_sha256, "expected payload sha256")?;
        validate_sha256(&input.expected_base_state_sha256, "expected base-state sha256")?;
        let canonical_request = canonical_submit_request(&input)?;
        let workspace_id = input.workspace_id;
        let proposal_id = input.proposal_id;
        lock_operation(workspace_id, "submit", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "submit", &input.idempotency_key).await? {
            return replay_or_conflict(existing, &canonical_request);
        }

        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "draft" {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: only draft proposals can be submitted",
            ));
        }
        if proposal.active_payload_sha256 != input.expected_payload_sha256
            || proposal.base_state_sha256 != input.expected_base_state_sha256
        {
            return Err(laravel::Error::msg(
                "proposal_stale_hash: active payload or base-state hash does not match submission input",
            ));
        }
        let payload_version = lock_payload_version(workspace_id, proposal.active_payload_version_id).await?;
        ensure_supported_base_state_schema(&payload_version)?;

        let effect_rows = active_effect_rows(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        if effect_rows.is_empty() {
            return Err(laravel::Error::msg("proposal requires at least one effect"));
        }
        let unresolved_rows: Vec<(Uuid, String)> = db::query!(
            "SELECT ingestion_item_id, action_family FROM proposal_items
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
               AND payload_version_id = {proposal.active_payload_version_id} AND outcome_status IS NULL
             ORDER BY ingestion_item_id, action_family"
        )
        .select()
        .await?
        .into_iter()
        .map(|row| {
            let ingestion_item_id: Uuid = row.try_get("ingestion_item_id")?;
            let action_family: String = row.try_get("action_family")?;
            Ok((ingestion_item_id, action_family))
        })
        .collect::<laravel::Result<Vec<_>>>()?;
        if unresolved_rows.is_empty() {
            return Err(laravel::Error::msg(
                "proposal_no_unresolved_effects: all active payload items already have terminal outcomes",
            ));
        }
        let unresolved_keys = unresolved_rows.into_iter().collect::<BTreeSet<_>>();
        let submittable_effect_rows = effect_rows
            .iter()
            .filter(|row| unresolved_keys.contains(&(row.ingestion_item_id, row.action_family.as_str().to_owned())))
            .cloned()
            .collect::<Vec<_>>();
        lock_ingestion_items(workspace_id, &effect_rows).await?;
        if let Some(conflict) = find_open_overlap(workspace_id, proposal_id, &submittable_effect_rows).await? {
            return Err(laravel::Error::msg(format!(
                "proposal_overlap_conflict: {} already has an open {} proposal",
                conflict.ingestion_item_id, conflict.action_family
            )));
        }

        let nonce = str::uuid();
        #[derive(db::FromRow)]
        struct SubmissionRow {
            nonce: Option<Uuid>,
            expires_at: Option<laravel::time::Timestamp>,
        }
        let submission: SubmissionRow = db::query!(
            "UPDATE proposals
             SET status = 'pending_review', nonce = {nonce},
                 expires_at = now() + INTERVAL '30 minutes', submitted_at = now(), updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'draft'
             RETURNING nonce, expires_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("proposal submission lost status race"))?;

        let active_version_id = proposal.active_payload_version_id;
        db::query!(
            "UPDATE proposal_items
             SET open_status = 'pending_review', updated_at = now()
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {active_version_id}
               AND outcome_status IS NULL"
        )
        .update()
        .await?;
        move_submitted_rows_to_proposal_open(workspace_id, &submittable_effect_rows, actor).await?;

        insert_event(
            workspace_id,
            proposal_id,
            Some(active_version_id),
            None,
            actor,
            "proposal.submitted",
            Some("draft"),
            Some("pending_review"),
            None,
            json!({"nonce": nonce, "expiry_minutes": DEFAULT_PENDING_REVIEW_EXPIRY_MINUTES}),
        )
        .await?;

        let outcome = ProposalOperationOutcome {
            proposal_id,
            payload_version_id: active_version_id,
            version_number: active_version_number(workspace_id, proposal_id, active_version_id).await?,
            status: "pending_review".into(),
            payload_sha256: proposal.active_payload_sha256,
            base_state_sha256: proposal.base_state_sha256,
            nonce: submission.nonce,
            expires_at: submission.expires_at.map(|value| value.to_string()),
            idempotent_replay: false,
        };
        insert_operation(
            workspace_id,
            proposal_id,
            "submit",
            &input.idempotency_key,
            &canonical_request,
            &outcome,
        )
        .await?;
        Ok(outcome)
    }

    /// Validates the immutable approval fence without applying any effect. PR7 composes this with
    /// base-state freshness, role revalidation, row locking, and transactional application.
    pub async fn validate_pending_review_approval(
        workspace_id: Uuid,
        proposal_id: Uuid,
        expected_payload_sha256: &str,
        expected_base_state_sha256: &str,
        nonce: Uuid,
    ) -> laravel::Result<Proposal> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "pending_review" {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: proposal is not pending review",
            ));
        }
        let expired: bool = db::query!(
            "SELECT (expires_at <= now()) FROM proposals
             WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
        )
        .scalar()
        .await?
        .unwrap_or(true);
        if expired {
            return Err(laravel::Error::msg(
                "proposal_expired: pending review expiry has elapsed",
            ));
        }
        if proposal.nonce != Some(nonce) || proposal.nonce_consumed_at.is_some() {
            return Err(laravel::Error::msg("proposal_nonce_mismatch"));
        }
        if proposal.active_payload_sha256 != expected_payload_sha256
            || proposal.base_state_sha256 != expected_base_state_sha256
        {
            return Err(laravel::Error::msg(
                "proposal_stale_hash: approval hash does not match the frozen active payload",
            ));
        }
        Ok(proposal)
    }

    /// Marks an elapsed pending-review proposal expired, releases overlap fencing, and invalidates
    /// its nonce without applying any effect. Intended for the sweeper in a later job lane.
    pub async fn expire_pending_review(
        workspace_id: Uuid,
        proposal_id: Uuid,
        actor: IngestionActor,
    ) -> laravel::Result<()> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "pending_review" {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: only pending_review proposals can expire",
            ));
        }
        let expired: bool = db::query!(
            "SELECT (expires_at <= now()) FROM proposals
             WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if !expired {
            return Err(laravel::Error::msg(
                "proposal_not_expired: pending review expiry has not elapsed",
            ));
        }
        transition_open_proposal_terminal(
            workspace_id,
            proposal_id,
            proposal.active_payload_version_id,
            proposal.status.as_str(),
            "expired",
            actor,
            None,
            None,
        )
        .await
    }

    /// Cancels a draft or unapproved pending-review proposal. Cancellation never applies effects,
    /// releases overlap fencing, and consumes the pending-review nonce when present.
    pub async fn cancel_before_approval(
        workspace_id: Uuid,
        proposal_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<()> {
        Self::cancel_before_approval_with_item_outcome_reason(workspace_id, proposal_id, actor, reason, None).await
    }

    pub(crate) async fn cancel_before_approval_with_item_outcome_reason(
        workspace_id: Uuid,
        proposal_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
        item_outcome_reason: Option<&str>,
    ) -> laravel::Result<()> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if !matches!(proposal.status.as_str(), "draft" | "pending_review") {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: only draft or unapproved pending_review proposals can be cancelled",
            ));
        }
        transition_open_proposal_terminal(
            workspace_id,
            proposal_id,
            proposal.active_payload_version_id,
            proposal.status.as_str(),
            "cancelled",
            actor,
            reason,
            item_outcome_reason,
        )
        .await
    }

    /// Rejects an unapproved pending-review proposal. Rejection is terminal, releases overlap
    /// fencing, and never applies effects.
    pub async fn reject_before_approval(
        workspace_id: Uuid,
        proposal_id: Uuid,
        actor: IngestionActor,
        reason: Option<String>,
    ) -> laravel::Result<Uuid> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "pending_review" {
            return Err(laravel::Error::msg(
                "proposal_invalid_status: only unapproved pending_review proposals can be rejected",
            ));
        }
        let active_payload_version_id = proposal.active_payload_version_id;
        transition_open_proposal_terminal(
            workspace_id,
            proposal_id,
            active_payload_version_id,
            proposal.status.as_str(),
            "rejected",
            actor,
            reason,
            Some("rejected_by_user"),
        )
        .await?;
        Ok(active_payload_version_id)
    }

    /// Recomputes the live low-risk staging base state for the active payload and detects staleness.
    /// Must run inside `with_workspace_context`; this performs no mutation.
    pub async fn validate_base_state_fresh(workspace_id: Uuid, proposal_id: Uuid) -> laravel::Result<()> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        let rows = active_effect_rows(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        let payload_version = lock_payload_version(workspace_id, proposal.active_payload_version_id).await?;
        let (snapshot, schema_version) =
            live_base_state_matching_payload_version(workspace_id, &rows, &payload_version).await?;
        let live_hash = versioned_base_state_hash(&schema_version, &snapshot.canonical_json)?;
        if live_hash != proposal.base_state_sha256 {
            return Err(laravel::Error::msg(
                "proposal_stale_base_state: live base-state hash differs from frozen proposal hash",
            ));
        }
        Ok(())
    }
}

fn frozen_base_state_schema_version(payload_version: &ProposalPayloadVersion) -> laravel::Result<String> {
    let frozen: Value =
        serde_json::from_str(&payload_version.canonical_base_state_json).map_err(laravel::Error::from)?;
    Ok(frozen
        .get("schema_version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

fn ensure_supported_base_state_schema(payload_version: &ProposalPayloadVersion) -> laravel::Result<()> {
    let schema_version = frozen_base_state_schema_version(payload_version)?;
    if schema_version == PROPOSAL_BASE_STATE_SCHEMA_VERSION {
        return Ok(());
    }
    if schema_version == LEGACY_PROPOSAL_BASE_STATE_SCHEMA_VERSION {
        return Err(laravel::Error::msg(
            "legacy proposal base-state schema books.proposal.base_state.v1 is not supported; cancel or expire the legacy proposal and recreate it as v2",
        ));
    }
    Err(laravel::Error::msg(format!(
        "unsupported proposal base-state schema version: {schema_version}"
    )))
}

async fn live_base_state_matching_payload_version(
    workspace_id: Uuid,
    rows: &[EffectRow],
    payload_version: &ProposalPayloadVersion,
) -> laravel::Result<(BaseStateSnapshot, String)> {
    ensure_supported_base_state_schema(payload_version)?;
    let schema_version = frozen_base_state_schema_version(payload_version)?;
    let snapshot =
        snapshot_base_state_for_rows_with_review_axis(workspace_id, rows, true, false, &schema_version).await?;
    Ok((snapshot, schema_version))
}

fn versioned_base_state_hash(schema_version: &str, canonical_json: &str) -> laravel::Result<String> {
    match schema_version {
        PROPOSAL_BASE_STATE_SCHEMA_VERSION => Ok(domain_hash(BASE_STATE_HASH_DOMAIN, canonical_json)),
        other => Err(laravel::Error::msg(format!(
            "unsupported proposal base-state schema version: {other}"
        ))),
    }
}

impl ProposalService {
    /// Approves a pending-review staged-effects proposal. Must run inside `with_workspace_context`.
    pub async fn approve(
        workspace_id: Uuid,
        input: ApprovalRequestInput,
        actor: IngestionActor,
    ) -> laravel::Result<ApprovalOutcome> {
        let canonical_request = canonical_approval_request_json(&input)?;
        if input.workspace_id != workspace_id {
            return Err(laravel::Error::msg(
                "proposal_workspace_mismatch: approval request workspace does not match the service workspace",
            ));
        }
        if input.selected_proposal_item_ids.is_empty() {
            return Err(laravel::Error::msg(
                "approval requires at least one selected proposal item",
            ));
        }
        if input.selected_proposal_item_ids.len() > MAX_APPROVAL_ITEMS {
            return Err(laravel::Error::msg("approval exceeds maximum 1000 selected items"));
        }

        lock_operation(workspace_id, "approve", &input.idempotency_key).await?;
        if let Some(existing) = find_operation(workspace_id, "approve", &input.idempotency_key).await? {
            return replay_approval_or_conflict(existing, &canonical_request);
        }
        if actor.actor_type != ActorType::User {
            return Err(laravel::Error::msg(
                "proposal_approval_forbidden: approval requires an explicit user actor",
            ));
        }
        require_approval_capability(workspace_id, actor.user_id).await?;

        let proposal = Self::validate_pending_review_approval(
            workspace_id,
            input.proposal_id,
            &input.payload_sha256,
            &input.base_state_sha256,
            input.nonce,
        )
        .await?;
        if proposal.active_payload_version_id != input.payload_version_id {
            return Err(laravel::Error::msg(
                "proposal_stale_hash: approval payload version does not match the active payload version",
            ));
        }
        let payload_version = lock_payload_version(workspace_id, input.payload_version_id).await?;
        let item_rows = active_proposal_items(workspace_id, input.proposal_id, input.payload_version_id).await?;
        if item_rows.is_empty() {
            return Err(laravel::Error::msg("approval proposal has no active payload items"));
        }
        let selected = input
            .selected_proposal_item_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let item_ids = item_rows.iter().map(|row| row.id).collect::<BTreeSet<_>>();
        if let Some(missing) = selected.difference(&item_ids).next() {
            return Err(laravel::Error::msg(format!(
                "approval selected proposal item {missing} is not in the active payload version"
            )));
        }

        if let Some(terminal_selected) = item_rows
            .iter()
            .find(|row| row.outcome_status.is_some() && selected.contains(&row.id))
        {
            return Err(laravel::Error::msg(format!(
                "approval_selected_terminal_item: proposal item {} already has terminal outcome {}",
                terminal_selected.id,
                terminal_selected.outcome_status.as_deref().unwrap_or("unknown")
            )));
        }
        let unresolved_rows = item_rows
            .iter()
            .filter(|row| row.outcome_status.is_none())
            .cloned()
            .collect::<Vec<_>>();
        if unresolved_rows.is_empty() {
            return Err(laravel::Error::msg(
                "approval_no_unresolved_items: all active payload items already have terminal outcomes",
            ));
        }
        let mut selected_rows = Vec::new();
        let mut unselected_ids = Vec::new();
        for row in &unresolved_rows {
            if selected.contains(&row.id) {
                selected_rows.push(row.clone());
            } else {
                unselected_ids.push(row.id);
            }
        }
        if selected_rows.is_empty() {
            return Err(laravel::Error::msg(
                "approval_no_unresolved_items: approval selected no unresolved proposal items",
            ));
        }

        lock_application_entities(workspace_id, &item_rows).await?;
        let effect_rows = active_effect_rows(workspace_id, input.proposal_id, input.payload_version_id).await?;
        let (snapshot, schema_version) =
            live_base_state_matching_payload_version(workspace_id, &effect_rows, &payload_version).await?;
        let live_hash = versioned_base_state_hash(&schema_version, &snapshot.canonical_json)?;
        if live_hash != proposal.base_state_sha256 {
            return Err(laravel::Error::msg(
                "proposal_stale_base_state: live base-state hash differs from frozen proposal hash",
            ));
        }

        let apply_token = str::uuid();
        let approval_hash = approval_request_hash(&canonical_request);
        let proposal_id = input.proposal_id;
        let payload_version_id = input.payload_version_id;
        let approval_key = input.idempotency_key.clone();
        let approved_by = actor.user_id;
        db::query!(
            "UPDATE proposals
             SET status = 'approved', approved_by = {approved_by}, approved_at = now(),
                 approval_request_sha256 = {approval_hash}, approval_idempotency_key = {approval_key},
                 apply_token = {apply_token}, apply_attempts = 0,
                 apply_lease_expires_at = now() + INTERVAL '120 seconds',
                 apply_worker_id = NULL, apply_heartbeat_at = NULL, nonce_consumed_at = now(), updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'pending_review'"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE proposal_items
             SET open_status = 'approved', updated_at = now()
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
               AND outcome_status IS NULL"
        )
        .update()
        .await?;

        for item_id in &unselected_ids {
            let reason = "not_selected";
            db::query!(
                "UPDATE proposal_items
                 SET outcome_status = 'not_selected', outcome_reason = {reason}, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {item_id}"
            )
            .update()
            .await?;
        }
        let selected_count = selected_rows.len() as i64;
        let not_selected_count = unselected_ids.len() as i64;
        insert_event(
            workspace_id,
            proposal_id,
            Some(payload_version_id),
            None,
            actor,
            "proposal.approved",
            Some("pending_review"),
            Some("approved"),
            None,
            json!({
                "approval_request_sha256": approval_hash,
                "selected_count": selected_count,
                "not_selected_count": not_selected_count,
            }),
        )
        .await?;

        let frozen_base_state: Value =
            serde_json::from_str(&payload_version.canonical_base_state_json).map_err(laravel::Error::from)?;
        let outcome = if selected_rows.len() <= MAX_SYNC_APPROVAL_ITEMS {
            let item_outcomes = apply_item_rows(
                workspace_id,
                &proposal,
                &selected_rows,
                &frozen_base_state,
                false,
                apply_token,
                1,
                0,
                actor,
                &input.idempotency_key,
            )
            .await?;
            let counts = outcome_counts(&item_outcomes);
            let successful = counts.applied + counts.skipped_already_applied;
            let terminal_status = if successful == selected_count && not_selected_count == 0 {
                "applied"
            } else {
                "partially_applied"
            };
            db::query!(
                "UPDATE proposals
                 SET status = {terminal_status}, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'approved'"
            )
            .update()
            .await?;
            db::query!(
                "UPDATE proposal_items
                 SET open_status = NULL, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}"
            )
            .update()
            .await?;
            insert_event(
                workspace_id,
                proposal_id,
                Some(payload_version_id),
                None,
                actor,
                "proposal.apply_completed",
                Some("approved"),
                Some(terminal_status),
                None,
                json!({
                    "apply_token": apply_token,
                    "mode": "synchronous",
                    "applied_count": counts.applied,
                    "skipped_already_applied_count": counts.skipped_already_applied,
                    "validation_failed_count": counts.validation_failed,
                    "stale_count": counts.stale,
                    "not_selected_count": not_selected_count,
                }),
            )
            .await?;
            recompute_review_states_after_proposal_close(workspace_id, proposal_id, payload_version_id, actor).await?;
            ApprovalOutcome {
                proposal_id,
                payload_version_id,
                status: terminal_status.into(),
                mode: "synchronous".into(),
                apply_token: Some(apply_token),
                selected_count,
                applied_count: counts.applied,
                skipped_already_applied_count: counts.skipped_already_applied,
                validation_failed_count: counts.validation_failed,
                stale_count: counts.stale,
                not_selected_count,
                idempotent_replay: false,
            }
        } else {
            db::query!(
                "UPDATE proposals
                 SET status = 'applying', apply_attempts = 1, updated_at = now()
                 WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'approved'"
            )
            .update()
            .await?;
            db::query!(
                "UPDATE proposal_items
                 SET open_status = 'applying', updated_at = now()
                 WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
                   AND open_status IS NOT NULL"
            )
            .update()
            .await?;
            insert_event(
                workspace_id,
                proposal_id,
                Some(payload_version_id),
                None,
                actor,
                "proposal.apply_started",
                Some("approved"),
                Some("applying"),
                None,
                json!({
                    "apply_token": apply_token,
                    "attempt": 1,
                    "selected_count": selected_count,
                }),
            )
            .await?;
            ApprovalOutcome {
                proposal_id,
                payload_version_id,
                status: "applying".into(),
                mode: "asynchronous".into(),
                apply_token: Some(apply_token),
                selected_count,
                applied_count: 0,
                skipped_already_applied_count: 0,
                validation_failed_count: 0,
                stale_count: 0,
                not_selected_count,
                idempotent_replay: false,
            }
        };

        insert_approval_operation(
            workspace_id,
            proposal_id,
            &input.idempotency_key,
            &canonical_request,
            &outcome,
        )
        .await?;

        if outcome.mode == "asynchronous" {
            crate::jobs::ApplyProposalJob {
                workspace_id,
                proposal_id,
                apply_token,
                attempt: 1,
                worker_id: str::uuid(),
            }
            .dispatch()
            .await?;
        }
        Ok(outcome)
    }

    /// Claims and applies at most one deterministic chunk. Must run inside `with_workspace_context`.
    pub async fn apply_next_chunk(
        workspace_id: Uuid,
        proposal_id: Uuid,
        apply_token: Uuid,
        worker_id: Uuid,
        attempt: i32,
    ) -> laravel::Result<ApplyChunkOutcome> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "applying"
            || proposal.apply_token != Some(apply_token)
            || proposal.apply_attempts != attempt
        {
            return Ok(ApplyChunkOutcome {
                claimed: false,
                complete: proposal.status != "applying",
                processed_count: 0,
            });
        }
        let lease_active: bool = db::query!(
            "SELECT (apply_lease_expires_at IS NOT NULL AND apply_lease_expires_at > now())
             FROM proposals WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if lease_active
            && proposal
                .apply_worker_id
                .is_some_and(|active_worker| active_worker != worker_id)
        {
            return Ok(ApplyChunkOutcome {
                claimed: false,
                complete: false,
                processed_count: 0,
            });
        }
        db::query!(
            "UPDATE proposals
             SET apply_worker_id = {worker_id}, apply_heartbeat_at = now(),
                 apply_lease_expires_at = now() + INTERVAL '120 seconds', updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
        )
        .update()
        .await?;

        let approval_capability = current_approval_capability(workspace_id, proposal.approved_by).await?;
        let payload_version = lock_payload_version(workspace_id, proposal.active_payload_version_id).await?;
        let rows = active_proposal_items(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        lock_application_entities(workspace_id, &rows).await?;
        let pending = rows
            .iter()
            .filter(|row| row.outcome_status.is_none())
            .cloned()
            .collect::<Vec<_>>();
        let actor = IngestionActor {
            actor_type: ActorType::Job,
            user_id: proposal.approved_by,
            correlation_id: proposal.correlation_id,
        };
        if pending.is_empty() {
            finalize_application(workspace_id, &proposal, &rows, actor, "asynchronous").await?;
            return Ok(ApplyChunkOutcome {
                claimed: true,
                complete: true,
                processed_count: 0,
            });
        }

        let mut grouped: Vec<(Uuid, Vec<ProposalItem>)> = Vec::new();
        for row in pending {
            if let Some((_, rows)) = grouped
                .last_mut()
                .filter(|(item_id, _)| *item_id == row.ingestion_item_id)
            {
                rows.push(row);
            } else {
                grouped.push((row.ingestion_item_id, vec![row]));
            }
        }
        let mut chunk = Vec::new();
        for (_, group) in grouped {
            if !chunk.is_empty() && chunk.len() + group.len() > MAX_SYNC_APPROVAL_ITEMS {
                break;
            }
            chunk.extend(group);
            if chunk.len() >= MAX_SYNC_APPROVAL_ITEMS {
                break;
            }
        }
        let chunk_index: i32 = db::query!(
            "SELECT COALESCE(MAX(chunk_index) + 1, 0)
             FROM proposal_effect_applications
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND apply_token = {apply_token}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        let frozen_base_state: Value =
            serde_json::from_str(&payload_version.canonical_base_state_json).map_err(laravel::Error::from)?;
        let idempotency_key = proposal
            .approval_idempotency_key
            .clone()
            .ok_or_else(|| laravel::Error::msg("applying proposal is missing approval idempotency key"))?;
        let outcomes = if approval_capability.is_some() {
            apply_item_rows(
                workspace_id,
                &proposal,
                &chunk,
                &frozen_base_state,
                true,
                apply_token,
                attempt,
                chunk_index,
                actor,
                &idempotency_key,
            )
            .await?
        } else {
            let mut outcomes = Vec::new();
            for row in &chunk {
                outcomes.push(
                    record_item_outcome(
                        workspace_id,
                        &proposal,
                        row,
                        "validation_failed",
                        Some("approval_capability_revoked".into()),
                        json!({"approved_by": proposal.approved_by}),
                        apply_token,
                        attempt,
                        chunk_index,
                        "applying",
                        actor,
                        &idempotency_key,
                    )
                    .await?,
                );
            }
            outcomes
        };
        db::query!(
            "UPDATE proposals
             SET apply_heartbeat_at = now(), apply_lease_expires_at = now() + INTERVAL '120 seconds', updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND apply_worker_id = {worker_id}"
        )
        .update()
        .await?;
        Ok(ApplyChunkOutcome {
            claimed: true,
            complete: false,
            processed_count: outcomes.len(),
        })
    }

    /// Terminally fails the current apply generation after a job-level error.
    /// Must run inside workspace context.
    /// The token/attempt generation must still match after the proposal row lock is acquired.
    pub async fn fail_apply_attempt(
        workspace_id: Uuid,
        proposal_id: Uuid,
        apply_token: Uuid,
        apply_attempt: i32,
        reason: String,
    ) -> laravel::Result<bool> {
        Self::fail_apply_attempt_inner(workspace_id, proposal_id, (apply_token, apply_attempt), false, reason).await
    }

    /// Terminally fails a stale scanned apply generation only if its lease is still expired
    /// after the proposal row lock is acquired. A healthy worker that refreshed its lease while
    /// the sweeper waited for the lock therefore leaves the generation untouched.
    pub async fn fail_stale_apply_attempt_generation(
        workspace_id: Uuid,
        proposal_id: Uuid,
        apply_token: Uuid,
        apply_attempts: i32,
        reason: String,
    ) -> laravel::Result<bool> {
        Self::fail_apply_attempt_inner(workspace_id, proposal_id, (apply_token, apply_attempts), true, reason).await
    }

    async fn fail_apply_attempt_inner(
        workspace_id: Uuid,
        proposal_id: Uuid,
        expected_generation: (Uuid, i32),
        require_expired_lease: bool,
        reason: String,
    ) -> laravel::Result<bool> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        if proposal.status != "applying" {
            return Ok(false);
        }
        let (apply_token, apply_attempts) = expected_generation;
        if proposal.apply_token != Some(apply_token) || proposal.apply_attempts != apply_attempts {
            return Ok(false);
        }
        if require_expired_lease {
            let lease_still_expired: bool = db::query!(
                "SELECT (apply_lease_expires_at IS NULL OR apply_lease_expires_at <= now())
                 FROM proposals
                 WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("applying proposal missing for lease revalidation"))?;
            if !lease_still_expired {
                return Ok(false);
            }
        }
        let rows = active_proposal_items(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        let apply_token = proposal
            .apply_token
            .ok_or_else(|| laravel::Error::msg("applying proposal is missing apply token"))?;
        let approval_key = proposal
            .approval_idempotency_key
            .clone()
            .ok_or_else(|| laravel::Error::msg("applying proposal is missing approval idempotency key"))?;
        let chunk_index: i32 = db::query!(
            "SELECT COALESCE(MAX(chunk_index) + 1, 0)
             FROM proposal_effect_applications
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND apply_token = {apply_token}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        let failure_actor = IngestionActor::system(proposal.correlation_id);
        for row in rows.iter().filter(|row| row.outcome_status.is_none()) {
            record_item_outcome(
                workspace_id,
                &proposal,
                row,
                "failed_internal",
                Some("apply_attempt_exhausted".into()),
                json!({
                    "failure_classification": "internal_error",
                    "failure_detail": reason,
                    "retryable": false,
                }),
                apply_token,
                proposal.apply_attempts,
                chunk_index,
                "applying",
                failure_actor,
                &approval_key,
            )
            .await?;
        }
        db::query!(
            "UPDATE proposals
             SET status = 'failed', failure_reason = {reason}, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'applying'"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE proposal_items
             SET open_status = NULL, updated_at = now()
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
               AND payload_version_id = {proposal.active_payload_version_id}"
        )
        .update()
        .await?;
        let actor = IngestionActor::system(proposal.correlation_id);
        insert_event(
            workspace_id,
            proposal_id,
            Some(proposal.active_payload_version_id),
            None,
            actor,
            "proposal.apply_failed",
            Some("applying"),
            Some("failed"),
            Some(reason),
            json!({"apply_token": proposal.apply_token, "apply_attempts": proposal.apply_attempts}),
        )
        .await?;
        recompute_review_states_after_proposal_close(
            workspace_id,
            proposal_id,
            proposal.active_payload_version_id,
            actor,
        )
        .await?;
        Ok(true)
    }
}

pub fn canonical_json(value: &Value) -> laravel::Result<String> {
    let mut out = String::new();
    write_canonical_json(value, &mut out)?;
    Ok(out)
}

pub fn proposal_payload_hash(canonical_payload_json: &str) -> String {
    domain_hash(PAYLOAD_HASH_DOMAIN, canonical_payload_json)
}

pub fn proposal_base_state_hash(canonical_base_state_json: &str) -> String {
    domain_hash(BASE_STATE_HASH_DOMAIN, canonical_base_state_json)
}

pub fn canonical_approval_request_json(input: &ApprovalRequestInput) -> laravel::Result<String> {
    validate_idempotency_key(&input.idempotency_key)?;
    validate_sha256(&input.payload_sha256, "payload sha256")?;
    validate_sha256(&input.base_state_sha256, "base-state sha256")?;
    let mut selected = input.selected_proposal_item_ids.clone();
    selected.sort();
    if selected.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(laravel::Error::msg(
            "approval selected proposal item IDs must be unique",
        ));
    }
    canonical_json(&json!({
        "base_state_sha256": input.base_state_sha256,
        "idempotency_key": input.idempotency_key,
        "nonce": input.nonce,
        "payload_sha256": input.payload_sha256,
        "payload_version_id": input.payload_version_id,
        "proposal_id": input.proposal_id,
        "schema_version": "books.proposal.approval_request.v1",
        "selected_proposal_item_ids": selected,
    }))
}

pub fn approval_request_hash(canonical_approval_request_json: &str) -> String {
    domain_hash(APPROVAL_REQUEST_HASH_DOMAIN, canonical_approval_request_json)
}

pub async fn snapshot_base_state_for_effects(
    workspace_id: Uuid,
    effects: &[ProposalEffectInput],
) -> laravel::Result<BaseStateSnapshot> {
    let rows = effects.iter().map(EffectRow::from_input).collect::<Vec<_>>();
    snapshot_base_state_for_rows(workspace_id, &rows, false).await
}

pub struct BaseStateSnapshot {
    pub canonical_json: String,
}

#[derive(Clone)]
struct EffectRow {
    ingestion_item_id: Uuid,
    action_family: ProposalActionFamily,
    target_account_id: Option<Uuid>,
    target_party_id: Option<Uuid>,
}

impl EffectRow {
    fn from_input(input: &ProposalEffectInput) -> Self {
        Self {
            ingestion_item_id: input.ingestion_item_id,
            action_family: input.action_family,
            target_account_id: input.target_account_id,
            target_party_id: input.target_party_id,
        }
    }
}

async fn snapshot_base_state_for_rows(
    workspace_id: Uuid,
    rows: &[EffectRow],
    allow_missing_targets: bool,
) -> laravel::Result<BaseStateSnapshot> {
    snapshot_base_state_for_rows_with_review_axis(
        workspace_id,
        rows,
        allow_missing_targets,
        false,
        PROPOSAL_BASE_STATE_SCHEMA_VERSION,
    )
    .await
}

async fn snapshot_base_state_for_rows_with_review_axis(
    workspace_id: Uuid,
    rows: &[EffectRow],
    allow_missing_targets: bool,
    include_review_axis: bool,
    schema_version: &str,
) -> laravel::Result<BaseStateSnapshot> {
    let mut item_ids = BTreeSet::new();
    let mut account_ids = BTreeSet::new();
    let mut party_ids = BTreeSet::new();
    for row in rows {
        item_ids.insert(row.ingestion_item_id);
        if let Some(id) = row.target_account_id {
            account_ids.insert(id);
        }
        if let Some(id) = row.target_party_id {
            party_ids.insert(id);
        }
    }

    let mut items = Vec::new();
    for item_id in item_ids {
        items.push(snapshot_item(workspace_id, item_id, include_review_axis).await?);
    }
    let mut accounts = Vec::new();
    for account_id in account_ids {
        accounts.push(snapshot_account_for_base_state(workspace_id, account_id, allow_missing_targets).await?);
    }
    let mut parties = Vec::new();
    for party_id in party_ids {
        parties.push(snapshot_party_for_base_state(workspace_id, party_id, allow_missing_targets).await?);
    }

    canonical_json(&json!({
        "items": items,
        "normalizer_version": PROPOSAL_NORMALIZER_VERSION,
        "schema_version": schema_version,
        "target_entities": {
            "accounts": accounts,
            "parties": parties,
        },
        "workspace_id": workspace_id,
    }))
    .map(|canonical_json| BaseStateSnapshot { canonical_json })
}

#[derive(db::FromRow)]
struct ItemBaseRow {
    id: Uuid,
    envelope_id: Uuid,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
    version: i32,
    transaction_date: Date,
    description_normalized: String,
    reference_normalized: Option<String>,
    strong_reference: Option<String>,
    payee_normalized: Option<String>,
    amount: Decimal,
    currency_code: String,
    direction: String,
    dedupe_hash: String,
    envelope_version: i32,
    target_kind: String,
    financial_account_id: Option<Uuid>,
}

async fn snapshot_item(workspace_id: Uuid, item_id: Uuid, include_review_axis: bool) -> laravel::Result<Value> {
    let item: Option<ItemBaseRow> = db::query!(
        "SELECT i.id, i.envelope_id, i.ingestion_state, i.review_state, i.commit_state, i.version,
                i.transaction_date, i.description_normalized, i.reference_normalized, i.strong_reference,
                i.payee_normalized, i.amount, i.currency_code, i.direction, i.dedupe_hash,
                e.envelope_version, e.target_kind, e.financial_account_id
         FROM ingestion_items i
         INNER JOIN ingestion_envelopes e
           ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
         WHERE i.workspace_id = {workspace_id} AND i.id = {item_id}"
    )
    .select_one_as()
    .await?;
    let Some(item) = item else {
        return Err(laravel::Error::msg(format!(
            "ingestion item {item_id} not found for proposal base state"
        )));
    };
    let assignment: Option<IngestionItemStagingAssignment> = db::query!(
        "SELECT * FROM ingestion_item_staging_assignments
         WHERE workspace_id = {workspace_id} AND item_id = {item_id}"
    )
    .select_one_as()
    .await?;
    let assignment_json = assignment
        .map(|assignment| {
            let mut tags = assignment
                .tags
                .as_array()
                .ok_or_else(|| laravel::Error::msg("staging assignment tags must be an array"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| laravel::Error::msg("staging assignment tags must be strings"))
                })
                .collect::<laravel::Result<Vec<_>>>()?;
            tags.sort();
            Ok::<Value, laravel::Error>(json!({
                "assigned_account_id": assignment.assigned_account_id,
                "assigned_party_id": assignment.assigned_party_id,
                "assignment_version": assignment.assignment_version,
                "tags": tags,
            }))
        })
        .transpose()?;

    let mut snapshot = json!({
        "amount": item.amount.normalized().to_string(),
        "commit_state": item.commit_state,
        "currency_code": item.currency_code,
        "dedupe_hash": item.dedupe_hash,
        "description_normalized": item.description_normalized,
        "direction": item.direction,
        "envelope": {
            "envelope_id": item.envelope_id,
            "envelope_version": item.envelope_version,
            "financial_account_id": item.financial_account_id,
            "target_kind": item.target_kind,
        },
        "ingestion_item_id": item.id,
        "ingestion_state": item.ingestion_state,
        "normalized_fields": {
            "description": item.description_normalized,
            "payee": item.payee_normalized,
            "reference": item.reference_normalized,
            "strong_reference": item.strong_reference,
        },
        "payee_normalized": item.payee_normalized,
        "reference_normalized": item.reference_normalized,
        "staging_assignment": assignment_json,
        "strong_reference": item.strong_reference,
        "transaction_date": item.transaction_date.to_string(),
    });
    if include_review_axis {
        snapshot["review_state"] = json!(item.review_state);
        snapshot["version"] = json!(item.version);
    }
    Ok(snapshot)
}

async fn snapshot_account_optional(workspace_id: Uuid, account_id: Uuid) -> laravel::Result<Option<Value>> {
    let account: Option<Account> =
        db::query!("SELECT * FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}")
            .select_one_as()
            .await?;
    Ok(account.map(|account| {
        json!({
            "account_id": account.id,
            "account_number": account.account_number,
            "account_type": account.account_type,
            "currency_code": account.currency_code,
            "is_active": account.is_active,
            "name": account.name,
            "normal_balance": account.normal_balance,
            "updated_at": account.updated_at.to_string(),
        })
    }))
}

async fn snapshot_account_for_base_state(
    workspace_id: Uuid,
    account_id: Uuid,
    allow_missing: bool,
) -> laravel::Result<Value> {
    if let Some(snapshot) = snapshot_account_optional(workspace_id, account_id).await? {
        return Ok(snapshot);
    }
    if allow_missing {
        return Ok(json!({"account_id": account_id, "missing": true}));
    }
    Err(laravel::Error::msg(format!(
        "target account {account_id} not found for proposal base state"
    )))
}

async fn snapshot_party_optional(workspace_id: Uuid, party_id: Uuid) -> laravel::Result<Option<Value>> {
    let party: Option<Party> =
        db::query!("SELECT * FROM parties WHERE workspace_id = {workspace_id} AND id = {party_id}")
            .select_one_as()
            .await?;
    Ok(party.map(|party| {
        json!({
            "is_active": party.is_active,
            "name": party.name,
            "party_id": party.id,
            "party_type": party.party_type,
            "updated_at": party.updated_at.to_string(),
        })
    }))
}

async fn snapshot_party_for_base_state(
    workspace_id: Uuid,
    party_id: Uuid,
    allow_missing: bool,
) -> laravel::Result<Value> {
    if let Some(snapshot) = snapshot_party_optional(workspace_id, party_id).await? {
        return Ok(snapshot);
    }
    if allow_missing {
        return Ok(json!({"missing": true, "party_id": party_id}));
    }
    Err(laravel::Error::msg(format!(
        "target party {party_id} not found for proposal base state"
    )))
}

fn validate_effect_shapes(effects: &[ProposalEffectInput]) -> laravel::Result<()> {
    if effects.is_empty() {
        return Err(laravel::Error::msg("proposal requires at least one effect"));
    }
    if effects.len() > MAX_PROPOSAL_EFFECTS {
        return Err(laravel::Error::msg("proposal exceeds maximum 1000 effects"));
    }
    let mut unique = BTreeSet::new();
    for effect in effects {
        if !effect.action_family.is_evaluable_in_pr6() {
            return Err(laravel::Error::msg(format!(
                "{} effects are schema-reserved but not evaluable in PR6",
                effect.action_family.as_str()
            )));
        }
        if !unique.insert((effect.ingestion_item_id, effect.action_family)) {
            return Err(laravel::Error::msg(
                "proposal cannot contain duplicate item/action-family effects",
            ));
        }
        match effect.action_family {
            ProposalActionFamily::AssignCategory => {
                if effect.target_account_id.is_none()
                    || effect.target_party_id.is_some()
                    || !effect.tags.is_empty()
                    || effect.review_route.is_some()
                {
                    return Err(laravel::Error::msg(
                        "assign_category requires exactly target_account_id",
                    ));
                }
            }
            ProposalActionFamily::AssignParty => {
                if effect.target_party_id.is_none()
                    || effect.target_account_id.is_some()
                    || !effect.tags.is_empty()
                    || effect.review_route.is_some()
                {
                    return Err(laravel::Error::msg("assign_party requires exactly target_party_id"));
                }
            }
            ProposalActionFamily::AddTag => {
                canonical_tag_set(&effect.tags)?;
                if effect.target_account_id.is_some()
                    || effect.target_party_id.is_some()
                    || effect.review_route.is_some()
                {
                    return Err(laravel::Error::msg("add_tag requires exactly a non-empty tag set"));
                }
            }
            ProposalActionFamily::RouteReview => {
                if effect.review_route.is_none()
                    || effect.target_account_id.is_some()
                    || effect.target_party_id.is_some()
                    || !effect.tags.is_empty()
                {
                    return Err(laravel::Error::msg("route_review requires exactly review_route"));
                }
            }
            ProposalActionFamily::JournalCommit
            | ProposalActionFamily::StatementCommit
            | ProposalActionFamily::ReconciliationMatch => unreachable!(),
        }
    }
    Ok(())
}

async fn validate_effect_targets(workspace_id: Uuid, effects: &[ProposalEffectInput]) -> laravel::Result<()> {
    let mut items = BTreeSet::new();
    let mut accounts = BTreeSet::new();
    let mut parties = BTreeSet::new();
    for effect in effects {
        items.insert(effect.ingestion_item_id);
        if let Some(id) = effect.target_account_id {
            accounts.insert(id);
        }
        if let Some(id) = effect.target_party_id {
            parties.insert(id);
        }
    }
    for item_id in items {
        let exists: Option<Uuid> =
            db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id}")
                .scalar()
                .await?;
        if exists.is_none() {
            return Err(laravel::Error::msg(format!("ingestion item {item_id} not found")));
        }
    }
    for account_id in accounts {
        let exists: Option<Uuid> =
            db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}")
                .scalar()
                .await?;
        if exists.is_none() {
            return Err(laravel::Error::msg(format!("target account {account_id} not found")));
        }
    }
    for party_id in parties {
        let exists: Option<Uuid> =
            db::query!("SELECT id FROM parties WHERE workspace_id = {workspace_id} AND id = {party_id}")
                .scalar()
                .await?;
        if exists.is_none() {
            return Err(laravel::Error::msg(format!("target party {party_id} not found")));
        }
    }
    Ok(())
}

fn canonical_payload_json(proposal_type: &str, effects: &[ProposalEffectInput]) -> laravel::Result<String> {
    canonical_json(&json!({
        "effects": canonical_effects_json(effects)?,
        "evaluator_version": PROPOSAL_EVALUATOR_VERSION,
        "normalizer_version": PROPOSAL_NORMALIZER_VERSION,
        "proposal_type": proposal_type,
        "schema_version": PROPOSAL_PAYLOAD_SCHEMA_VERSION,
    }))
}

fn canonical_effects_json(effects: &[ProposalEffectInput]) -> laravel::Result<Vec<Value>> {
    let mut sorted = effects.to_vec();
    sorted.sort_by_key(|effect| (effect.ingestion_item_id, effect.action_family));
    sorted
        .iter()
        .map(|effect| {
            Ok(json!({
                "action_family": effect.action_family.as_str(),
                "effect": effect_payload_json(effect)?,
                "ingestion_item_id": effect.ingestion_item_id,
            }))
        })
        .collect()
}

fn canonical_create_request(input: &NewProposalInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "effects": canonical_effects_json(&input.effects)?,
        "operation": "create",
        "proposal_type": input.proposal_type,
        "provenance": {
            "agent": input.agent_provenance.as_ref().map(agent_provenance_json),
            "rule_version_id": input.rule_version_id,
            "simulation_id": input.simulation_id,
        },
    }))
}

fn canonical_revise_request(input: &ReviseProposalInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "effects": canonical_effects_json(&input.effects)?,
        "operation": "revise",
        "proposal_id": input.proposal_id,
    }))
}

fn effect_payload_json(effect: &ProposalEffectInput) -> laravel::Result<Value> {
    Ok(match effect.action_family {
        ProposalActionFamily::AssignCategory => json!({"target_account_id": effect.target_account_id}),
        ProposalActionFamily::AssignParty => json!({"target_party_id": effect.target_party_id}),
        ProposalActionFamily::AddTag => json!({
            "tags": canonical_tag_set(&effect.tags)?
        }),
        ProposalActionFamily::RouteReview => json!({
            "target_review_state": effect.review_route.map(ReviewRoute::as_str)
        }),
        ProposalActionFamily::JournalCommit
        | ProposalActionFamily::StatementCommit
        | ProposalActionFamily::ReconciliationMatch => json!({}),
    })
}

fn canonical_tag_set(tags: &[String]) -> laravel::Result<Vec<String>> {
    if tags.is_empty() {
        return Err(laravel::Error::msg("add_tag requires a non-empty tag set"));
    }
    let mut canonical = BTreeSet::new();
    for raw in tags {
        let tag = normalize_manual_csv_text(raw);
        if tag.is_empty() || tag.chars().count() > 128 {
            return Err(laravel::Error::msg(
                "add_tag tags must normalize to 1 to 128 characters",
            ));
        }
        canonical.insert(tag);
    }
    Ok(canonical.into_iter().collect())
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
    if let Some(model_version) = agent.model_version.as_deref()
        && (model_version.trim().is_empty() || model_version.len() > MAX_AGENT_TEXT_BYTES)
    {
        return Err(laravel::Error::msg("invalid model_version"));
    }
    Ok(())
}

fn canonical_submit_request(input: &SubmitProposalInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "expected_base_state_sha256": input.expected_base_state_sha256,
        "expected_payload_sha256": input.expected_payload_sha256,
        "operation": "submit",
        "proposal_id": input.proposal_id,
    }))
}

#[derive(Debug, Clone)]
enum EffectPlan {
    AssignCategory(Uuid),
    AssignParty(Uuid),
    AddTags(Vec<String>),
    RouteReview(ReviewState),
}

#[derive(Debug)]
enum EffectValidation {
    Valid(EffectPlan),
    Failed {
        status: &'static str,
        reason: String,
        metadata: Value,
    },
}

#[derive(Debug, Default)]
struct OutcomeCounts {
    applied: i64,
    skipped_already_applied: i64,
    validation_failed: i64,
    stale: i64,
}

fn outcome_counts(outcomes: &[ItemApplicationOutcome]) -> OutcomeCounts {
    let mut counts = OutcomeCounts::default();
    for outcome in outcomes {
        match outcome.status {
            "applied" => counts.applied += 1,
            "skipped_already_applied" => counts.skipped_already_applied += 1,
            "validation_failed" => counts.validation_failed += 1,
            "stale" => counts.stale += 1,
            _ => {}
        }
    }
    counts
}

#[derive(Debug)]
struct ItemApplicationOutcome {
    proposal_item_id: Uuid,
    status: &'static str,
}

async fn current_approval_capability(
    workspace_id: Uuid,
    user_id: Option<i64>,
) -> laravel::Result<Option<WorkspaceRole>> {
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members
         WHERE workspace_id = {workspace_id} AND user_id = {user_id}
         FOR UPDATE"
    )
    .scalar()
    .await?;
    let Some(role) = role else {
        return Ok(None);
    };
    let role = role.parse::<WorkspaceRole>().map_err(laravel::Error::msg)?;
    Ok(role.can_post_journals().then_some(role))
}

async fn require_approval_capability(workspace_id: Uuid, user_id: Option<i64>) -> laravel::Result<WorkspaceRole> {
    current_approval_capability(workspace_id, user_id)
        .await?
        .ok_or_else(|| {
            laravel::Error::msg(
                "proposal_approval_forbidden: approving categorization proposals requires an authenticated workspace user with can_post_journals",
            )
        })
}

async fn lock_payload_version(workspace_id: Uuid, payload_version_id: Uuid) -> laravel::Result<ProposalPayloadVersion> {
    db::query!(
        "SELECT * FROM proposal_payload_versions
         WHERE workspace_id = {workspace_id} AND id = {payload_version_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("proposal payload version not found"))
}

async fn active_proposal_items(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
) -> laravel::Result<Vec<ProposalItem>> {
    db::query!(
        "SELECT * FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
         ORDER BY ingestion_item_id, action_family, id"
    )
    .select_as()
    .await
}

fn effect_uuid(effect: &Value, key: &str) -> laravel::Result<Option<Uuid>> {
    effect
        .get(key)
        .and_then(Value::as_str)
        .map(Uuid::from_str)
        .transpose()
        .map_err(|_| laravel::Error::msg(format!("invalid {key} in proposal effect")))
}

pub(crate) async fn lock_assignment_advisory_in_canonical_order(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<()> {
    let mut item_ids = item_ids.to_vec();
    item_ids.sort();
    item_ids.dedup();
    for item_id in item_ids {
        let assignment_lock_key = format!("proposal-staging-assignment:{workspace_id}:{item_id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({assignment_lock_key}, 0))")
            .statement()
            .await?;
    }
    Ok(())
}

async fn lock_application_entities(workspace_id: Uuid, rows: &[ProposalItem]) -> laravel::Result<()> {
    let mut item_ids = BTreeSet::new();
    let mut account_ids = BTreeSet::new();
    let mut party_ids = BTreeSet::new();
    for row in rows {
        item_ids.insert(row.ingestion_item_id);
        if let Some(id) = effect_uuid(&row.effect, "target_account_id")? {
            account_ids.insert(id);
        }
        if let Some(id) = effect_uuid(&row.effect, "target_party_id")? {
            party_ids.insert(id);
        }
    }
    let ordered_item_ids = item_ids.iter().copied().collect::<Vec<_>>();
    lock_assignment_advisory_in_canonical_order(workspace_id, &ordered_item_ids).await?;
    crate::ingestion::lock_items_in_canonical_order(workspace_id, item_ids.iter().copied()).await?;
    for account_id in account_ids {
        db::query!(
            "SELECT id FROM accounts
             WHERE workspace_id = {workspace_id} AND id = {account_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    for party_id in party_ids {
        db::query!(
            "SELECT id FROM parties
             WHERE workspace_id = {workspace_id} AND id = {party_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    for item_id in item_ids {
        db::query!(
            "SELECT id FROM ingestion_item_staging_assignments
             WHERE workspace_id = {workspace_id} AND item_id = {item_id}
             FOR UPDATE"
        )
        .statement()
        .await?;
    }
    Ok(())
}

#[derive(db::FromRow)]
struct ItemApplicationState {
    ingestion_state: String,
    review_state: String,
    commit_state: String,
}

async fn item_application_state(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<ItemApplicationState> {
    db::query!(
        "SELECT ingestion_state, review_state, commit_state
         FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("ingestion item not found during proposal application"))
}

fn json_array_contains_exact(array: Option<&Value>, expected: &Value) -> bool {
    array
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(|value| value == expected))
}

async fn frozen_item_matches(workspace_id: Uuid, item_id: Uuid, frozen: &Value) -> laravel::Result<bool> {
    let include_review_axis = frozen.get("items").and_then(Value::as_array).is_some_and(|items| {
        items.iter().any(|item| {
            item.get("ingestion_item_id").and_then(Value::as_str) == Some(item_id.to_string().as_str())
                && item.get("review_state").is_some()
        })
    });
    let live = snapshot_item(workspace_id, item_id, include_review_axis).await?;
    Ok(json_array_contains_exact(frozen.get("items"), &live))
}

async fn frozen_target_matches(
    workspace_id: Uuid,
    family: &str,
    target_id: Uuid,
    frozen: &Value,
) -> laravel::Result<bool> {
    match family {
        "assign_category" => {
            let Some(live) = snapshot_account_optional(workspace_id, target_id).await? else {
                return Ok(false);
            };
            Ok(json_array_contains_exact(
                frozen
                    .get("target_entities")
                    .and_then(|entities| entities.get("accounts")),
                &live,
            ))
        }
        "assign_party" => {
            let Some(live) = snapshot_party_optional(workspace_id, target_id).await? else {
                return Ok(false);
            };
            Ok(json_array_contains_exact(
                frozen
                    .get("target_entities")
                    .and_then(|entities| entities.get("parties")),
                &live,
            ))
        }
        _ => Ok(true),
    }
}

async fn validate_effect(
    workspace_id: Uuid,
    row: &ProposalItem,
    item_state: &ItemApplicationState,
    frozen: &Value,
    item_is_fresh: bool,
    validate_freshness: bool,
) -> laravel::Result<EffectValidation> {
    if validate_freshness && !item_is_fresh {
        return Ok(EffectValidation::Failed {
            status: "stale",
            reason: "base_state_changed".into(),
            metadata: json!({"ingestion_item_id": row.ingestion_item_id}),
        });
    }
    if item_state.ingestion_state != "normalized" {
        return Ok(EffectValidation::Failed {
            status: "validation_failed",
            reason: "ingestion_item_not_normalized".into(),
            metadata: json!({"ingestion_state": item_state.ingestion_state}),
        });
    }
    let commit_state = CommitState::parse(&item_state.commit_state)?;
    if matches!(
        commit_state,
        CommitState::CommitInProgress
            | CommitState::JournalDraftCommitted
            | CommitState::JournalPostCommitted
            | CommitState::StatementLineCommitted
    ) {
        return Ok(EffectValidation::Failed {
            status: "validation_failed",
            reason: "commit_already_started".into(),
            metadata: json!({"commit_state": item_state.commit_state}),
        });
    }
    let review_state = ReviewState::parse(&item_state.review_state)?;
    if review_state == ReviewState::Rejected
        && matches!(
            row.action_family.as_str(),
            "assign_category" | "assign_party" | "add_tag"
        )
    {
        return Ok(EffectValidation::Failed {
            status: "validation_failed",
            reason: "review_state_rejected".into(),
            metadata: json!({"review_state": item_state.review_state}),
        });
    }

    match row.action_family.as_str() {
        "assign_category" => {
            let Some(target) = effect_uuid(&row.effect, "target_account_id")? else {
                return Ok(validation_failure("missing_target_account_id"));
            };
            if validate_freshness && !frozen_target_matches(workspace_id, "assign_category", target, frozen).await? {
                return Ok(stale_target_failure("target_account_state_changed"));
            }
            let account: Option<Account> =
                db::query!("SELECT * FROM accounts WHERE workspace_id = {workspace_id} AND id = {target}")
                    .select_one_as()
                    .await?;
            let Some(account) = account else {
                return Ok(validation_failure("target_account_not_found"));
            };
            if !account.is_active {
                return Ok(validation_failure("target_account_inactive"));
            }
            Ok(EffectValidation::Valid(EffectPlan::AssignCategory(target)))
        }
        "assign_party" => {
            let Some(target) = effect_uuid(&row.effect, "target_party_id")? else {
                return Ok(validation_failure("missing_target_party_id"));
            };
            if validate_freshness && !frozen_target_matches(workspace_id, "assign_party", target, frozen).await? {
                return Ok(stale_target_failure("target_party_state_changed"));
            }
            let party: Option<Party> =
                db::query!("SELECT * FROM parties WHERE workspace_id = {workspace_id} AND id = {target}")
                    .select_one_as()
                    .await?;
            let Some(party) = party else {
                return Ok(validation_failure("target_party_not_found"));
            };
            if !party.is_active {
                return Ok(validation_failure("target_party_inactive"));
            }
            Ok(EffectValidation::Valid(EffectPlan::AssignParty(target)))
        }
        "add_tag" => {
            let tags = row
                .effect
                .get("tags")
                .and_then(Value::as_array)
                .ok_or_else(|| laravel::Error::msg("add_tag effect missing tags array"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| laravel::Error::msg("add_tag effect tags must be strings"))
                })
                .collect::<laravel::Result<Vec<_>>>()?;
            let tags = match canonical_tag_set(&tags) {
                Ok(tags) => tags,
                Err(_) => return Ok(validation_failure("invalid_tag_set")),
            };
            Ok(EffectValidation::Valid(EffectPlan::AddTags(tags)))
        }
        "route_review" => {
            let target = match row.effect.get("target_review_state").and_then(Value::as_str) {
                Some("unreviewed") => ReviewState::Unreviewed,
                Some("needs_review") => ReviewState::NeedsReview,
                Some("ready") => ReviewState::Ready,
                _ => return Ok(validation_failure("invalid_review_route")),
            };
            let current = ReviewState::parse(&item_state.review_state)?;
            if current != target && !current.can_transition_to(target) {
                return Ok(EffectValidation::Failed {
                    status: "validation_failed",
                    reason: "invalid_review_transition".into(),
                    metadata: json!({
                        "current_review_state": current.as_str(),
                        "target_review_state": target.as_str(),
                    }),
                });
            }
            Ok(EffectValidation::Valid(EffectPlan::RouteReview(target)))
        }
        _ => Ok(validation_failure("unsupported_action_family")),
    }
}

fn validation_failure(reason: &str) -> EffectValidation {
    EffectValidation::Failed {
        status: "validation_failed",
        reason: reason.into(),
        metadata: json!({}),
    }
}

fn stale_target_failure(reason: &str) -> EffectValidation {
    EffectValidation::Failed {
        status: "stale",
        reason: reason.into(),
        metadata: json!({}),
    }
}

async fn current_assignment(
    workspace_id: Uuid,
    item_id: Uuid,
) -> laravel::Result<Option<IngestionItemStagingAssignment>> {
    db::query!(
        "SELECT * FROM ingestion_item_staging_assignments
         WHERE workspace_id = {workspace_id} AND item_id = {item_id}"
    )
    .select_one_as()
    .await
}

fn assignment_tags(assignment: Option<&IngestionItemStagingAssignment>) -> laravel::Result<Vec<String>> {
    let Some(assignment) = assignment else {
        return Ok(Vec::new());
    };
    assignment
        .tags
        .as_array()
        .ok_or_else(|| laravel::Error::msg("staging assignment tags must be an array"))?
        .iter()
        .map(|tag| {
            tag.as_str()
                .map(str::to_owned)
                .ok_or_else(|| laravel::Error::msg("staging assignment tags must be strings"))
        })
        .collect()
}

async fn execute_effect_plan(
    workspace_id: Uuid,
    item_id: Uuid,
    plan: &EffectPlan,
    actor: IngestionActor,
) -> laravel::Result<&'static str> {
    match plan {
        EffectPlan::AssignCategory(target) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            if assignment.as_ref().and_then(|row| row.assigned_account_id) == Some(*target) {
                return Ok("skipped_already_applied");
            }
            upsert_assignment(workspace_id, item_id, Some(*target), None, None).await?;
            Ok("applied")
        }
        EffectPlan::AssignParty(target) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            if assignment.as_ref().and_then(|row| row.assigned_party_id) == Some(*target) {
                return Ok("skipped_already_applied");
            }
            upsert_assignment(workspace_id, item_id, None, Some(*target), None).await?;
            Ok("applied")
        }
        EffectPlan::AddTags(tags) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            let existing = assignment_tags(assignment.as_ref())?;
            let existing_set = existing.iter().cloned().collect::<BTreeSet<_>>();
            if tags.iter().all(|tag| existing_set.contains(tag)) {
                return Ok("skipped_already_applied");
            }
            let union = existing_set
                .into_iter()
                .chain(tags.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            upsert_assignment(workspace_id, item_id, None, None, Some(union)).await?;
            Ok("applied")
        }
        EffectPlan::RouteReview(target) => {
            let current: Option<String> = db::query!(
                "SELECT review_state FROM ingestion_items
                 WHERE workspace_id = {workspace_id} AND id = {item_id}"
            )
            .scalar()
            .await?;
            if current.as_deref() == Some(target.as_str()) {
                return Ok("skipped_already_applied");
            }
            IngestionService::transition_review_state(
                workspace_id,
                item_id,
                *target,
                actor,
                Some("proposal approval applied review routing".into()),
            )
            .await?;
            Ok("applied")
        }
    }
}

async fn upsert_assignment(
    workspace_id: Uuid,
    item_id: Uuid,
    account: Option<Uuid>,
    party: Option<Uuid>,
    tags: Option<Vec<String>>,
) -> laravel::Result<()> {
    let existing = current_assignment(workspace_id, item_id).await?;
    if let Some(existing) = existing {
        let assigned_account = account.or(existing.assigned_account_id);
        let assigned_party = party.or(existing.assigned_party_id);
        let tags_json = tags.map_or(existing.tags, |tags| json!(tags));
        let assignment_id = existing.id;
        db::query!(
            "UPDATE ingestion_item_staging_assignments
             SET assigned_account_id = {assigned_account}, assigned_party_id = {assigned_party},
                 tags = {tags_json}, assignment_version = assignment_version + 1, updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {assignment_id}"
        )
        .update()
        .await?;
    } else {
        let id = str::uuid();
        let tags_json = json!(tags.unwrap_or_default());
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (
                 id, workspace_id, item_id, assigned_account_id, assigned_party_id, tags
             ) VALUES ({id}, {workspace_id}, {item_id}, {account}, {party}, {tags_json})"
        )
        .insert()
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_item_rows(
    workspace_id: Uuid,
    proposal: &Proposal,
    rows: &[ProposalItem],
    frozen_base_state: &Value,
    validate_freshness: bool,
    apply_token: Uuid,
    attempt: i32,
    chunk_index: i32,
    actor: IngestionActor,
    approval_idempotency_key: &str,
) -> laravel::Result<Vec<ItemApplicationOutcome>> {
    let mut grouped: Vec<(Uuid, Vec<ProposalItem>)> = Vec::new();
    for row in rows {
        if let Some((_, grouped_rows)) = grouped
            .last_mut()
            .filter(|(item_id, _)| *item_id == row.ingestion_item_id)
        {
            grouped_rows.push(row.clone());
        } else {
            grouped.push((row.ingestion_item_id, vec![row.clone()]));
        }
    }

    let mut outcomes = Vec::new();
    let event_from_status = if validate_freshness { "applying" } else { "approved" };
    for (item_id, group) in grouped {
        let item_state = item_application_state(workspace_id, item_id).await?;
        let item_is_fresh = if validate_freshness {
            frozen_item_matches(workspace_id, item_id, frozen_base_state).await?
        } else {
            true
        };
        let mut executable = Vec::new();
        for row in group {
            match validate_effect(
                workspace_id,
                &row,
                &item_state,
                frozen_base_state,
                item_is_fresh,
                validate_freshness,
            )
            .await?
            {
                EffectValidation::Valid(plan) => match rule_application_gate(workspace_id, &row, &plan).await? {
                    RuleApplicationGate::Apply => executable.push((row, plan)),
                    RuleApplicationGate::SkipAlreadyApplied { metadata } => {
                        let outcome = record_item_outcome(
                            workspace_id,
                            proposal,
                            &row,
                            "skipped_already_applied",
                            Some("rule_effect_already_applied".to_owned()),
                            metadata,
                            apply_token,
                            attempt,
                            chunk_index,
                            event_from_status,
                            actor,
                            approval_idempotency_key,
                        )
                        .await?;
                        outcomes.push(outcome);
                    }
                    RuleApplicationGate::ReapplicationForbidden { metadata } => {
                        let outcome = record_item_outcome(
                            workspace_id,
                            proposal,
                            &row,
                            "validation_failed",
                            Some("rule_effect_reapplication_forbidden".to_owned()),
                            metadata,
                            apply_token,
                            attempt,
                            chunk_index,
                            event_from_status,
                            actor,
                            approval_idempotency_key,
                        )
                        .await?;
                        outcomes.push(outcome);
                    }
                },
                EffectValidation::Failed {
                    status,
                    reason,
                    metadata,
                } => {
                    let outcome = record_item_outcome(
                        workspace_id,
                        proposal,
                        &row,
                        status,
                        Some(reason),
                        metadata,
                        apply_token,
                        attempt,
                        chunk_index,
                        event_from_status,
                        actor,
                        approval_idempotency_key,
                    )
                    .await?;
                    outcomes.push(outcome);
                }
            }
        }
        let mut applied_staging_effect = false;
        let mut has_route_review_effect = false;
        for (row, plan) in executable {
            let is_route_review = matches!(plan, EffectPlan::RouteReview(_));
            let is_staging_effect = matches!(
                plan,
                EffectPlan::AssignCategory(_) | EffectPlan::AssignParty(_) | EffectPlan::AddTags(_)
            );
            let status = execute_effect_plan(workspace_id, row.ingestion_item_id, &plan, actor).await?;
            has_route_review_effect |= is_route_review;
            applied_staging_effect |= is_staging_effect && status == "applied";
            let reason = (status == "skipped_already_applied").then(|| "exact_effect_already_present".to_owned());
            let outcome = record_item_outcome(
                workspace_id,
                proposal,
                &row,
                status,
                reason,
                json!({}),
                apply_token,
                attempt,
                chunk_index,
                event_from_status,
                actor,
                approval_idempotency_key,
            )
            .await?;
            outcomes.push(outcome);
        }
        if applied_staging_effect && !has_route_review_effect {
            transition_applied_staging_review_state(workspace_id, item_id, proposal.id, actor).await?;
        }
    }
    outcomes.sort_by_key(|outcome| outcome.proposal_item_id);
    Ok(outcomes)
}

#[allow(clippy::too_many_arguments)]
async fn record_item_outcome(
    workspace_id: Uuid,
    proposal: &Proposal,
    row: &ProposalItem,
    status: &'static str,
    reason: Option<String>,
    metadata: Value,
    apply_token: Uuid,
    attempt: i32,
    chunk_index: i32,
    event_from_status: &'static str,
    actor: IngestionActor,
    approval_idempotency_key: &str,
) -> laravel::Result<ItemApplicationOutcome> {
    let row_id = row.id;
    db::query!(
        "UPDATE proposal_items
         SET outcome_status = {status}, outcome_reason = {reason}, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {row_id}"
    )
    .update()
    .await?;

    let application_id = str::uuid();
    let proposal_id = proposal.id;
    let payload_version_id = proposal.active_payload_version_id;
    let ingestion_item_id = row.ingestion_item_id;
    let action_family = row.action_family.as_str();
    let effect = row.effect.clone();
    let idempotency_key = format!("apply:{approval_idempotency_key}:{apply_token}:{chunk_index}:{row_id}");
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    let record_metadata = json!({
        "effect_metadata": metadata,
        "proposal_item_id": row_id,
    });
    db::query!(
        "INSERT INTO proposal_effect_applications (
             id, workspace_id, proposal_id, proposal_item_id, payload_version_id, ingestion_item_id,
             action_family, effect, apply_token, attempt, chunk_index, idempotency_key,
             outcome_status, outcome_reason, metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {application_id}, {workspace_id}, {proposal_id}, {row_id}, {payload_version_id}, {ingestion_item_id},
             {action_family}, {effect}, {apply_token}, {attempt}, {chunk_index}, {idempotency_key},
             {status}, {reason}, {record_metadata}, {actor_type}, {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;

    if status == "applied" {
        record_rule_effect_applications(workspace_id, row, application_id, actor).await?;
    }

    insert_event(
        workspace_id,
        proposal.id,
        Some(proposal.active_payload_version_id),
        Some(row.id),
        actor,
        "proposal.item_outcome",
        Some(event_from_status),
        Some(status),
        reason.clone(),
        json!({
            "apply_token": apply_token,
            "attempt": attempt,
            "chunk_index": chunk_index,
            "outcome_status": status,
        }),
    )
    .await?;
    Ok(ItemApplicationOutcome {
        proposal_item_id: row.id,
        status,
    })
}

enum RuleApplicationGate {
    Apply,
    SkipAlreadyApplied { metadata: Value },
    ReapplicationForbidden { metadata: Value },
}

async fn rule_application_gate(
    workspace_id: Uuid,
    row: &ProposalItem,
    plan: &EffectPlan,
) -> laravel::Result<RuleApplicationGate> {
    let proposal_item_id = row.id;
    let linked_versions: Vec<Uuid> = db::query!(
        "SELECT rule_version_id FROM rule_proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_item_id = {proposal_item_id}
         ORDER BY rule_version_id"
    )
    .select_as()
    .await?;
    if linked_versions.is_empty() {
        return Ok(RuleApplicationGate::Apply);
    }
    let ingestion_item_id = row.ingestion_item_id;
    let action_family = row.action_family.as_str();
    let applied_versions: Vec<Uuid> = db::query!(
        "SELECT rule_version_id FROM rule_effect_applications
         WHERE workspace_id = {workspace_id} AND ingestion_item_id = {ingestion_item_id} AND action_family = {action_family}
         ORDER BY rule_version_id"
    )
    .select_as()
    .await?;
    let linked = linked_versions.iter().copied().collect::<BTreeSet<_>>();
    let applied = applied_versions
        .iter()
        .copied()
        .filter(|version| linked.contains(version))
        .collect::<BTreeSet<_>>();
    if applied.is_empty() {
        return Ok(RuleApplicationGate::Apply);
    }
    if applied != linked {
        return Ok(RuleApplicationGate::Apply);
    }
    let exact_effect_present = effect_exactly_present(workspace_id, row.ingestion_item_id, plan).await?;
    let metadata = json!({
        "applied_rule_version_ids": applied.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "exact_effect_present": exact_effect_present,
        "linked_rule_version_ids": linked.iter().map(ToString::to_string).collect::<Vec<_>>(),
    });
    if exact_effect_present {
        Ok(RuleApplicationGate::SkipAlreadyApplied { metadata })
    } else {
        Ok(RuleApplicationGate::ReapplicationForbidden { metadata })
    }
}

async fn effect_exactly_present(workspace_id: Uuid, item_id: Uuid, plan: &EffectPlan) -> laravel::Result<bool> {
    match plan {
        EffectPlan::AssignCategory(target) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            Ok(assignment.as_ref().and_then(|row| row.assigned_account_id) == Some(*target))
        }
        EffectPlan::AssignParty(target) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            Ok(assignment.as_ref().and_then(|row| row.assigned_party_id) == Some(*target))
        }
        EffectPlan::AddTags(tags) => {
            let assignment = current_assignment(workspace_id, item_id).await?;
            let existing = assignment_tags(assignment.as_ref())?;
            let existing = existing.iter().cloned().collect::<BTreeSet<_>>();
            Ok(tags.iter().all(|tag| existing.contains(tag)))
        }
        EffectPlan::RouteReview(target) => {
            let current: Option<String> = db::query!(
                "SELECT review_state FROM ingestion_items
                 WHERE workspace_id = {workspace_id} AND id = {item_id}"
            )
            .scalar()
            .await?;
            Ok(current.as_deref() == Some(target.as_str()))
        }
    }
}

async fn move_submitted_rows_to_proposal_open(
    workspace_id: Uuid,
    rows: &[EffectRow],
    actor: IngestionActor,
) -> laravel::Result<()> {
    let item_ids = rows.iter().map(|row| row.ingestion_item_id).collect::<BTreeSet<_>>();
    for item_id in item_ids {
        let current: Option<String> = db::query!(
            "SELECT review_state FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .scalar()
        .await?;
        let Some(current) = current else {
            continue;
        };
        let current = ReviewState::parse(&current)?;
        if matches!(current, ReviewState::Ready | ReviewState::StagingEffectApplied) {
            IngestionService::transition_review_state(
                workspace_id,
                item_id,
                ReviewState::ProposalOpen,
                actor,
                Some("proposal submitted for review".to_string()),
            )
            .await?;
        }
    }
    Ok(())
}

async fn transition_applied_staging_review_state(
    workspace_id: Uuid,
    item_id: Uuid,
    proposal_id: Uuid,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let has_other_open_proposal: bool = db::query!(
        "SELECT EXISTS(
             SELECT 1 FROM proposal_items
             WHERE workspace_id = {workspace_id} AND ingestion_item_id = {item_id}
               AND proposal_id <> {proposal_id} AND open_status IS NOT NULL
         )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if has_other_open_proposal {
        return Ok(());
    }
    let current: Option<String> = db::query!(
        "SELECT review_state FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}"
    )
    .scalar()
    .await?;
    if current.as_deref() == Some(ReviewState::ProposalOpen.as_str()) {
        IngestionService::transition_review_state(
            workspace_id,
            item_id,
            ReviewState::StagingEffectApplied,
            actor,
            Some("approved staging effect applied".to_string()),
        )
        .await?;
    }
    Ok(())
}

async fn recompute_review_states_after_proposal_close(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let item_ids: Vec<Uuid> = db::query!(
        "SELECT DISTINCT ingestion_item_id FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
         ORDER BY ingestion_item_id"
    )
    .select_as()
    .await?;
    lock_assignment_advisory_in_canonical_order(workspace_id, &item_ids).await?;
    for item_id in item_ids {
        #[derive(db::FromRow)]
        struct ReviewRecomputeRow {
            review_state: String,
            commit_state: String,
        }
        let state: Option<ReviewRecomputeRow> = db::query!(
            "SELECT review_state, commit_state FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .select_one_as()
        .await?;
        let Some(state) = state else {
            continue;
        };
        let commit_state = CommitState::parse(&state.commit_state)?;
        if matches!(
            commit_state,
            CommitState::CommitInProgress
                | CommitState::JournalDraftCommitted
                | CommitState::JournalPostCommitted
                | CommitState::StatementLineCommitted
        ) {
            continue;
        }
        let current = ReviewState::parse(&state.review_state)?;
        if matches!(
            current,
            ReviewState::Rejected | ReviewState::Unreviewed | ReviewState::NeedsReview
        ) {
            continue;
        }

        let has_open_proposal: bool = db::query!(
            "SELECT EXISTS(
                 SELECT 1 FROM proposal_items
                 WHERE workspace_id = {workspace_id} AND ingestion_item_id = {item_id} AND open_status IS NOT NULL
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if has_open_proposal {
            if matches!(current, ReviewState::Ready | ReviewState::StagingEffectApplied) {
                IngestionService::transition_review_state(
                    workspace_id,
                    item_id,
                    ReviewState::ProposalOpen,
                    actor,
                    Some("remaining open proposal recomputed".to_string()),
                )
                .await?;
            }
            continue;
        }

        let has_applied_staging_effect: bool = db::query!(
            "SELECT EXISTS(
                 SELECT 1 FROM proposal_effect_applications
                 WHERE workspace_id = {workspace_id} AND ingestion_item_id = {item_id}
                   AND outcome_status = 'applied'
                   AND action_family IN ('assign_category', 'assign_party', 'add_tag')
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if has_applied_staging_effect {
            if current == ReviewState::ProposalOpen {
                IngestionService::transition_review_state(
                    workspace_id,
                    item_id,
                    ReviewState::StagingEffectApplied,
                    actor,
                    Some("applied staging effect recomputed".to_string()),
                )
                .await?;
            }
            continue;
        }

        let has_attention_failure: bool = db::query!(
            "SELECT EXISTS(
                 SELECT 1 FROM proposal_effect_applications
                 WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND ingestion_item_id = {item_id}
                   AND outcome_status IN ('validation_failed', 'stale', 'failed_internal')
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if current == ReviewState::ProposalOpen {
            let next = if has_attention_failure {
                ReviewState::NeedsReview
            } else {
                ReviewState::Ready
            };
            IngestionService::transition_review_state(
                workspace_id,
                item_id,
                next,
                actor,
                Some("open proposal state recomputed after terminal outcome".to_string()),
            )
            .await?;
        }
    }
    Ok(())
}

async fn record_rule_effect_applications(
    workspace_id: Uuid,
    row: &ProposalItem,
    proposal_effect_application_id: Uuid,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let proposal_item_id = row.id;
    let links: Vec<RuleProposalItem> = db::query!(
        "SELECT * FROM rule_proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_item_id = {proposal_item_id}
         ORDER BY rule_version_id, rule_evaluation_id, id"
    )
    .select_as()
    .await?;
    let ingestion_item_id = row.ingestion_item_id;
    let action_family = row.action_family.as_str();
    let already_applied_versions: Vec<Uuid> = db::query!(
        "SELECT rule_version_id FROM rule_effect_applications
         WHERE workspace_id = {workspace_id} AND ingestion_item_id = {ingestion_item_id} AND action_family = {action_family}
         ORDER BY rule_version_id"
    )
    .select_as()
    .await?;
    let already_applied_versions = already_applied_versions.into_iter().collect::<BTreeSet<_>>();
    for link in links {
        if already_applied_versions.contains(&link.rule_version_id) {
            continue;
        }
        let provenance_canonical = canonical_json(&json!({
            "action_family": link.action_family,
            "ingestion_item_id": link.ingestion_item_id,
            "payload_version_id": link.payload_version_id,
            "proposal_effect_application_id": proposal_effect_application_id,
            "proposal_id": link.proposal_id,
            "proposal_item_id": link.proposal_item_id,
            "rule_evaluation_id": link.rule_evaluation_id,
            "rule_proposal_item_id": link.id,
            "rule_version_id": link.rule_version_id,
            "schema_version": "books.rule_effect_application.provenance.v1",
        }))?;
        let provenance_hash = domain_hash(RULE_EFFECT_PROVENANCE_HASH_DOMAIN, &provenance_canonical);
        let id = str::uuid();
        let rule_proposal_item_id = link.id;
        let rule_evaluation_id = link.rule_evaluation_id;
        let rule_version_id = link.rule_version_id;
        let proposal_id = link.proposal_id;
        let payload_version_id = link.payload_version_id;
        let ingestion_item_id = link.ingestion_item_id;
        let action_family = link.action_family.as_str();
        let actor_type = actor.actor_type.as_str();
        let actor_user_id = actor.user_id;
        let correlation_id = actor.correlation_id;
        db::query!(
            "INSERT INTO rule_effect_applications (
                 id, workspace_id, rule_proposal_item_id, rule_evaluation_id, rule_version_id,
                 proposal_id, proposal_item_id, payload_version_id, proposal_effect_application_id,
                 ingestion_item_id, action_family, canonical_provenance_sha256,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {id}, {workspace_id}, {rule_proposal_item_id}, {rule_evaluation_id}, {rule_version_id},
                 {proposal_id}, {proposal_item_id}, {payload_version_id}, {proposal_effect_application_id},
                 {ingestion_item_id}, {action_family}, {provenance_hash},
                 {actor_type}, {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
    }
    Ok(())
}

async fn finalize_application(
    workspace_id: Uuid,
    proposal: &Proposal,
    rows: &[ProposalItem],
    actor: IngestionActor,
    mode: &str,
) -> laravel::Result<()> {
    let successful = rows
        .iter()
        .filter(|row| {
            matches!(
                row.outcome_status.as_deref(),
                Some("applied" | "skipped_already_applied")
            )
        })
        .count();
    let terminal_status = if successful == rows.len() {
        "applied"
    } else {
        "partially_applied"
    };
    let proposal_id = proposal.id;
    db::query!(
        "UPDATE proposals
         SET status = {terminal_status}, apply_worker_id = NULL, apply_lease_expires_at = NULL,
             apply_heartbeat_at = NULL, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {proposal_id} AND status = 'applying'"
    )
    .update()
    .await?;
    let payload_version_id = proposal.active_payload_version_id;
    db::query!(
        "UPDATE proposal_items
         SET open_status = NULL, updated_at = now()
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}"
    )
    .update()
    .await?;
    insert_event(
        workspace_id,
        proposal.id,
        Some(proposal.active_payload_version_id),
        None,
        actor,
        "proposal.apply_completed",
        Some("applying"),
        Some(terminal_status),
        None,
        json!({
            "apply_token": proposal.apply_token,
            "mode": mode,
            "item_count": rows.len(),
            "successful_count": successful,
        }),
    )
    .await?;
    recompute_review_states_after_proposal_close(workspace_id, proposal.id, proposal.active_payload_version_id, actor)
        .await
}

fn approval_outcome_json(outcome: &ApprovalOutcome) -> Value {
    json!({
        "applied_count": outcome.applied_count,
        "apply_token": outcome.apply_token,
        "mode": outcome.mode,
        "not_selected_count": outcome.not_selected_count,
        "payload_version_id": outcome.payload_version_id,
        "proposal_id": outcome.proposal_id,
        "selected_count": outcome.selected_count,
        "skipped_already_applied_count": outcome.skipped_already_applied_count,
        "stale_count": outcome.stale_count,
        "status": outcome.status,
        "validation_failed_count": outcome.validation_failed_count,
    })
}

fn parse_approval_outcome(value: &Value) -> laravel::Result<ApprovalOutcome> {
    let string = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| laravel::Error::msg(format!("approval operation result missing {field}")))
    };
    let count = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_i64)
            .ok_or_else(|| laravel::Error::msg(format!("approval operation result missing {field}")))
    };
    let uuid = |field: &str| {
        Uuid::parse_str(&string(field)?)
            .map_err(|_| laravel::Error::msg(format!("invalid {field} in approval operation result")))
    };
    let apply_token = value
        .get("apply_token")
        .and_then(Value::as_str)
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| laravel::Error::msg("invalid apply_token in approval operation result"))?;
    Ok(ApprovalOutcome {
        proposal_id: uuid("proposal_id")?,
        payload_version_id: uuid("payload_version_id")?,
        status: string("status")?,
        mode: string("mode")?,
        apply_token,
        selected_count: count("selected_count")?,
        applied_count: count("applied_count")?,
        skipped_already_applied_count: count("skipped_already_applied_count")?,
        validation_failed_count: count("validation_failed_count")?,
        stale_count: count("stale_count")?,
        not_selected_count: count("not_selected_count")?,
        idempotent_replay: false,
    })
}

fn replay_approval_or_conflict(existing: OperationRow, canonical_request: &str) -> laravel::Result<ApprovalOutcome> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "proposal_idempotency_conflict: approval idempotency key was already used with a different request",
        ));
    }
    parse_approval_outcome(&existing.result_json).map(|mut outcome| {
        outcome.idempotent_replay = true;
        outcome
    })
}

async fn insert_approval_operation(
    workspace_id: Uuid,
    proposal_id: Uuid,
    key: &str,
    canonical_request: &str,
    outcome: &ApprovalOutcome,
) -> laravel::Result<()> {
    let id = str::uuid();
    let result_json = approval_outcome_json(outcome);
    db::query!(
        "INSERT INTO proposal_operation_idempotency (
             id, workspace_id, proposal_id, operation, idempotency_key, canonical_request_json, result_json
         ) VALUES ({id}, {workspace_id}, {proposal_id}, 'approve', {key}, {canonical_request}, {result_json})"
    )
    .insert()
    .await?;
    Ok(())
}

fn write_canonical_json(value: &Value, out: &mut String) -> laravel::Result<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                out.push_str(&number.to_string());
            } else {
                return Err(laravel::Error::msg(
                    "canonical proposal JSON forbids binary floating point numbers; use exact decimal strings",
                ));
            }
        }
        Value::String(value) => out.push_str(&serde_json::to_string(value).map_err(laravel::Error::from)?),
        Value::Array(values) => {
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_json(value, out)?;
            }
            out.push(']');
        }
        Value::Object(object) => {
            out.push('{');
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).map_err(laravel::Error::from)?);
                out.push(':');
                write_canonical_json(&object[key], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn domain_hash(domain: &str, canonical_json: &str) -> String {
    let mut bytes = domain.as_bytes().to_vec();
    bytes.extend_from_slice(canonical_json.as_bytes());
    hex::encode(Sha256::digest(bytes))
}

fn validate_sha256(value: &str, field: &str) -> laravel::Result<()> {
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err(laravel::Error::msg(format!("invalid lowercase sha256 for {field}")))
    }
}

fn validate_idempotency_key(value: &str) -> laravel::Result<()> {
    if value.trim().is_empty() || value.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        Err(laravel::Error::msg("invalid proposal idempotency key"))
    } else {
        Ok(())
    }
}

async fn lock_operation(workspace_id: Uuid, operation: &str, key: &str) -> laravel::Result<()> {
    let lock_key = format!("proposal-operation:{workspace_id}:{operation}:{key}");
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
         FROM proposal_operation_idempotency
         WHERE workspace_id = {workspace_id} AND operation = {operation} AND idempotency_key = {key}"
    )
    .select_one_as()
    .await
}

fn replay_or_conflict(existing: OperationRow, canonical_request: &str) -> laravel::Result<ProposalOperationOutcome> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "proposal_idempotency_conflict: idempotency key was already used with a different request",
        ));
    }
    parse_outcome(&existing.result_json).map(|mut outcome| {
        outcome.idempotent_replay = true;
        outcome
    })
}

fn outcome_json(outcome: &ProposalOperationOutcome) -> Value {
    json!({
        "base_state_sha256": outcome.base_state_sha256,
        "expires_at": outcome.expires_at,
        "nonce": outcome.nonce,
        "payload_sha256": outcome.payload_sha256,
        "payload_version_id": outcome.payload_version_id,
        "proposal_id": outcome.proposal_id,
        "status": outcome.status,
        "version_number": outcome.version_number,
    })
}

fn parse_outcome(value: &Value) -> laravel::Result<ProposalOperationOutcome> {
    let string = |field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| laravel::Error::msg(format!("proposal operation result missing {field}")))
    };
    let uuid = |field: &str| {
        Uuid::parse_str(&string(field)?)
            .map_err(|_| laravel::Error::msg(format!("invalid {field} in proposal operation result")))
    };
    let nonce = match value.get("nonce").and_then(Value::as_str) {
        Some(value) => Some(
            Uuid::parse_str(value).map_err(|_| laravel::Error::msg("invalid nonce in proposal operation result"))?,
        ),
        None => None,
    };
    Ok(ProposalOperationOutcome {
        proposal_id: uuid("proposal_id")?,
        payload_version_id: uuid("payload_version_id")?,
        version_number: value
            .get("version_number")
            .and_then(Value::as_i64)
            .ok_or_else(|| laravel::Error::msg("proposal operation result missing version_number"))?
            as i32,
        status: string("status")?,
        payload_sha256: string("payload_sha256")?,
        base_state_sha256: string("base_state_sha256")?,
        nonce,
        expires_at: value.get("expires_at").and_then(Value::as_str).map(str::to_owned),
        idempotent_replay: false,
    })
}

async fn insert_operation(
    workspace_id: Uuid,
    proposal_id: Uuid,
    operation: &str,
    key: &str,
    canonical_request: &str,
    outcome: &ProposalOperationOutcome,
) -> laravel::Result<()> {
    let id = str::uuid();
    let result_json = outcome_json(outcome);
    db::query!(
        "INSERT INTO proposal_operation_idempotency (
             id, workspace_id, proposal_id, operation, idempotency_key, canonical_request_json, result_json
         ) VALUES ({id}, {workspace_id}, {proposal_id}, {operation}, {key}, {canonical_request}, {result_json})"
    )
    .insert()
    .await?;
    Ok(())
}

pub(crate) async fn lock_proposal(workspace_id: Uuid, proposal_id: Uuid) -> laravel::Result<Proposal> {
    db::query!("SELECT * FROM proposals WHERE workspace_id = {workspace_id} AND id = {proposal_id} FOR UPDATE")
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("proposal not found"))
}

struct NewPayloadVersion<'a> {
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
    version_number: i32,
    canonical_payload: &'a str,
    payload_sha256: &'a str,
    canonical_base_state: &'a str,
    base_state_sha256: &'a str,
    actor: IngestionActor,
}

async fn insert_payload_version(input: NewPayloadVersion<'_>) -> laravel::Result<()> {
    let workspace_id = input.workspace_id;
    let proposal_id = input.proposal_id;
    let payload_version_id = input.payload_version_id;
    let version_number = input.version_number;
    let canonical_payload = input.canonical_payload;
    let payload_sha256 = input.payload_sha256;
    let canonical_base_state = input.canonical_base_state;
    let base_state_sha256 = input.base_state_sha256;
    let actor = input.actor;
    let schema_version = PROPOSAL_PAYLOAD_SCHEMA_VERSION;
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    db::query!(
        "INSERT INTO proposal_payload_versions (
             id, workspace_id, proposal_id, version_number, schema_version,
             canonical_payload_json, payload_sha256, canonical_base_state_json, base_state_sha256,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {payload_version_id}, {workspace_id}, {proposal_id}, {version_number}, {schema_version},
             {canonical_payload}, {payload_sha256}, {canonical_base_state}, {base_state_sha256},
             {actor_type}, {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

async fn insert_proposal_items(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
    effects: &[ProposalEffectInput],
) -> laravel::Result<()> {
    let mut sorted = effects.to_vec();
    sorted.sort_by_key(|effect| (effect.ingestion_item_id, effect.action_family));
    for effect in sorted {
        let id = str::uuid();
        let ingestion_item_id = effect.ingestion_item_id;
        let action_family = effect.action_family.as_str();
        let effect_json = effect_payload_json(&effect)?;
        let base_refs = match effect.action_family {
            ProposalActionFamily::AssignCategory => json!({"target_account_id": effect.target_account_id}),
            ProposalActionFamily::AssignParty => json!({"target_party_id": effect.target_party_id}),
            _ => json!({}),
        };
        db::query!(
            "INSERT INTO proposal_items (
                 id, workspace_id, proposal_id, payload_version_id, ingestion_item_id,
                 action_family, effect, base_entity_refs
             ) VALUES (
                 {id}, {workspace_id}, {proposal_id}, {payload_version_id}, {ingestion_item_id},
                 {action_family}, {effect_json}, {base_refs}
             )"
        )
        .insert()
        .await?;
    }
    Ok(())
}

async fn seal_payload_version(workspace_id: Uuid, payload_version_id: Uuid) -> laravel::Result<()> {
    db::query!(
        "UPDATE proposal_payload_versions
         SET sealed_at = now()
         WHERE workspace_id = {workspace_id} AND id = {payload_version_id} AND sealed_at IS NULL"
    )
    .update()
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_event(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Option<Uuid>,
    proposal_item_id: Option<Uuid>,
    actor: IngestionActor,
    event_type: &str,
    previous_status: Option<&str>,
    next_status: Option<&str>,
    reason: Option<String>,
    metadata: Value,
) -> laravel::Result<()> {
    let id = str::uuid();
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    db::query!(
        "INSERT INTO proposal_events (
             id, workspace_id, proposal_id, payload_version_id, proposal_item_id,
             actor_type, actor_user_id, event_type, previous_status, next_status, reason, metadata, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {proposal_id}, {payload_version_id}, {proposal_item_id},
             {actor_type}, {actor_user_id}, {event_type}, {previous_status}, {next_status}, {reason}, {metadata}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn transition_open_proposal_terminal(
    workspace_id: Uuid,
    proposal_id: Uuid,
    active_payload_version_id: Uuid,
    previous_status: &str,
    next_status: &str,
    actor: IngestionActor,
    reason: Option<String>,
    item_outcome_reason: Option<&str>,
) -> laravel::Result<()> {
    db::query!(
        "UPDATE proposals
         SET status = {next_status}, nonce_consumed_at = COALESCE(nonce_consumed_at, CASE WHEN nonce IS NULL THEN NULL ELSE now() END),
             updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
    )
    .update()
    .await?;
    let default_outcome_reason = match next_status {
        "expired" => "proposal_expired",
        "cancelled" => "proposal_cancelled",
        "superseded" => "proposal_superseded",
        _ => "proposal_terminal_transition",
    };
    let outcome_reason = item_outcome_reason.unwrap_or(default_outcome_reason);
    let item_outcome_status = if next_status == "rejected" {
        "rejected_by_user"
    } else {
        next_status
    };
    let affected_item_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
           AND payload_version_id = {active_payload_version_id} AND outcome_status IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    db::query!(
        "UPDATE proposal_items
         SET open_status = NULL, outcome_status = {item_outcome_status}, outcome_reason = {outcome_reason}, updated_at = now()
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {active_payload_version_id}
           AND outcome_status IS NULL"
    )
    .update()
    .await?;
    insert_event(
        workspace_id,
        proposal_id,
        Some(active_payload_version_id),
        None,
        actor,
        match next_status {
            "expired" => "proposal.expired",
            "cancelled" => "proposal.cancelled",
            "rejected" => "proposal.rejected",
            _ => "proposal.terminal_transition",
        },
        Some(previous_status),
        Some(next_status),
        reason,
        json!({
            "affected_item_count": affected_item_count,
            "terminal_outcome_reason": outcome_reason,
            "terminal_outcome_status": item_outcome_status,
        }),
    )
    .await?;
    recompute_review_states_after_proposal_close(workspace_id, proposal_id, active_payload_version_id, actor).await
}

#[derive(db::FromRow)]
struct ActiveEffectDbRow {
    ingestion_item_id: Uuid,
    action_family: String,
    effect: Value,
}

async fn active_effect_rows(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
) -> laravel::Result<Vec<EffectRow>> {
    let rows: Vec<ActiveEffectDbRow> = db::query!(
        "SELECT ingestion_item_id, action_family, effect
         FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
         ORDER BY ingestion_item_id, action_family"
    )
    .select_as()
    .await?;
    rows.into_iter()
        .map(|row| {
            let family = match row.action_family.as_str() {
                "assign_category" => ProposalActionFamily::AssignCategory,
                "assign_party" => ProposalActionFamily::AssignParty,
                "add_tag" => ProposalActionFamily::AddTag,
                "route_review" => ProposalActionFamily::RouteReview,
                "journal_commit" => ProposalActionFamily::JournalCommit,
                "statement_commit" => ProposalActionFamily::StatementCommit,
                "reconciliation_match" => ProposalActionFamily::ReconciliationMatch,
                other => return Err(laravel::Error::msg(format!("unknown proposal action family {other}"))),
            };
            Ok(EffectRow {
                ingestion_item_id: row.ingestion_item_id,
                action_family: family,
                target_account_id: row
                    .effect
                    .get("target_account_id")
                    .and_then(Value::as_str)
                    .map(Uuid::from_str)
                    .transpose()
                    .map_err(|_| laravel::Error::msg("invalid target_account_id in proposal item"))?,
                target_party_id: row
                    .effect
                    .get("target_party_id")
                    .and_then(Value::as_str)
                    .map(Uuid::from_str)
                    .transpose()
                    .map_err(|_| laravel::Error::msg("invalid target_party_id in proposal item"))?,
            })
        })
        .collect()
}

async fn lock_ingestion_items(workspace_id: Uuid, rows: &[EffectRow]) -> laravel::Result<()> {
    let mut item_ids = rows.iter().map(|row| row.ingestion_item_id).collect::<BTreeSet<_>>();
    for item_id in std::mem::take(&mut item_ids) {
        db::query!("SELECT id FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id} FOR UPDATE")
            .statement()
            .await?;
    }
    Ok(())
}

#[derive(db::FromRow)]
struct OpenOverlapRow {
    ingestion_item_id: Uuid,
    action_family: String,
}

async fn find_open_overlap(
    workspace_id: Uuid,
    proposal_id: Uuid,
    rows: &[EffectRow],
) -> laravel::Result<Option<OpenOverlapRow>> {
    for row in rows {
        let item_id = row.ingestion_item_id;
        let family = row.action_family.as_str();
        let conflict: Option<OpenOverlapRow> = db::query!(
            "SELECT ingestion_item_id, action_family
             FROM proposal_items
             WHERE workspace_id = {workspace_id}
               AND ingestion_item_id = {item_id}
               AND action_family = {family}
               AND open_status IS NOT NULL
               AND proposal_id <> {proposal_id}
             LIMIT 1"
        )
        .select_one_as()
        .await?;
        if conflict.is_some() {
            return Ok(conflict);
        }
    }
    Ok(None)
}

async fn active_version_number(
    workspace_id: Uuid,
    proposal_id: Uuid,
    payload_version_id: Uuid,
) -> laravel::Result<i32> {
    db::query!(
        "SELECT version_number FROM proposal_payload_versions
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND id = {payload_version_id}"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("active proposal payload version not found"))
}
