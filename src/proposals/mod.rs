use std::collections::BTreeSet;
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ingestion::{IngestionActor, manual_csv::normalize_manual_csv_text};
use crate::models::{Account, IngestionItemStagingAssignment, Party, Proposal};

pub const PROPOSAL_PAYLOAD_SCHEMA_VERSION: &str = "books.proposal.payload.v1";
pub const PROPOSAL_BASE_STATE_SCHEMA_VERSION: &str = "books.proposal.base_state.v1";
pub const PROPOSAL_EVALUATOR_VERSION: &str = "books.staged-effects-evaluator.v1";
pub const PROPOSAL_NORMALIZER_VERSION: &str = "books.proposal-normalizer.v1";
pub const DEFAULT_PENDING_REVIEW_EXPIRY_MINUTES: i64 = 30;
pub const MAX_PROPOSAL_EFFECTS: usize = 1_000;

const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
const MAX_AGENT_TEXT_BYTES: usize = 256;
const PAYLOAD_HASH_DOMAIN: &str = "books.proposal.payload.v1\0";
const BASE_STATE_HASH_DOMAIN: &str = "books.proposal.base_state.v1\0";
const APPROVAL_REQUEST_HASH_DOMAIN: &str = "books.proposal.approval_request.v1\0";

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
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub payload_sha256: String,
    pub base_state_sha256: String,
    pub nonce: Uuid,
    pub selected_proposal_item_ids: Vec<Uuid>,
    pub idempotency_key: String,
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

        let effect_rows = active_effect_rows(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        if effect_rows.is_empty() {
            return Err(laravel::Error::msg("proposal requires at least one effect"));
        }
        lock_ingestion_items(workspace_id, &effect_rows).await?;
        if let Some(conflict) = find_open_overlap(workspace_id, proposal_id, &effect_rows).await? {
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
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {active_version_id}"
        )
        .update()
        .await?;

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
        )
        .await
    }

    /// Recomputes the live low-risk staging base state for the active payload and detects staleness.
    /// Must run inside `with_workspace_context`; this performs no mutation.
    pub async fn validate_base_state_fresh(workspace_id: Uuid, proposal_id: Uuid) -> laravel::Result<()> {
        let proposal = lock_proposal(workspace_id, proposal_id).await?;
        let rows = active_effect_rows(workspace_id, proposal_id, proposal.active_payload_version_id).await?;
        let snapshot = snapshot_base_state_for_rows(workspace_id, &rows).await?;
        let live_hash = proposal_base_state_hash(&snapshot.canonical_json);
        if live_hash != proposal.base_state_sha256 {
            return Err(laravel::Error::msg(
                "proposal_stale_base_state: live base-state hash differs from frozen proposal hash",
            ));
        }
        Ok(())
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
    snapshot_base_state_for_rows(workspace_id, &rows).await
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

async fn snapshot_base_state_for_rows(workspace_id: Uuid, rows: &[EffectRow]) -> laravel::Result<BaseStateSnapshot> {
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
        items.push(snapshot_item(workspace_id, item_id).await?);
    }
    let mut accounts = Vec::new();
    for account_id in account_ids {
        accounts.push(snapshot_account(workspace_id, account_id).await?);
    }
    let mut parties = Vec::new();
    for party_id in party_ids {
        parties.push(snapshot_party(workspace_id, party_id).await?);
    }

    canonical_json(&json!({
        "items": items,
        "normalizer_version": PROPOSAL_NORMALIZER_VERSION,
        "schema_version": PROPOSAL_BASE_STATE_SCHEMA_VERSION,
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

async fn snapshot_item(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<Value> {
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

    Ok(json!({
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
        "review_state": item.review_state,
        "staging_assignment": assignment_json,
        "strong_reference": item.strong_reference,
        "transaction_date": item.transaction_date.to_string(),
        "version": item.version,
    }))
}

async fn snapshot_account(workspace_id: Uuid, account_id: Uuid) -> laravel::Result<Value> {
    let account: Option<Account> =
        db::query!("SELECT * FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id}")
            .select_one_as()
            .await?;
    let Some(account) = account else {
        return Err(laravel::Error::msg(format!(
            "target account {account_id} not found for proposal base state"
        )));
    };
    Ok(json!({
        "account_id": account.id,
        "account_number": account.account_number,
        "account_type": account.account_type,
        "currency_code": account.currency_code,
        "is_active": account.is_active,
        "name": account.name,
        "normal_balance": account.normal_balance,
        "updated_at": account.updated_at.to_string(),
    }))
}

async fn snapshot_party(workspace_id: Uuid, party_id: Uuid) -> laravel::Result<Value> {
    let party: Option<Party> =
        db::query!("SELECT * FROM parties WHERE workspace_id = {workspace_id} AND id = {party_id}")
            .select_one_as()
            .await?;
    let Some(party) = party else {
        return Err(laravel::Error::msg(format!(
            "target party {party_id} not found for proposal base state"
        )));
    };
    Ok(json!({
        "is_active": party.is_active,
        "name": party.name,
        "party_id": party.id,
        "party_type": party.party_type,
        "updated_at": party.updated_at.to_string(),
    }))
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

async fn lock_proposal(workspace_id: Uuid, proposal_id: Uuid) -> laravel::Result<Proposal> {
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

async fn transition_open_proposal_terminal(
    workspace_id: Uuid,
    proposal_id: Uuid,
    active_payload_version_id: Uuid,
    previous_status: &str,
    next_status: &str,
    actor: IngestionActor,
    reason: Option<String>,
) -> laravel::Result<()> {
    db::query!(
        "UPDATE proposals
         SET status = {next_status}, nonce_consumed_at = COALESCE(nonce_consumed_at, CASE WHEN nonce IS NULL THEN NULL ELSE now() END),
             updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
    )
    .update()
    .await?;
    let outcome_reason = match next_status {
        "expired" => "proposal_expired",
        "cancelled" => "proposal_cancelled",
        "superseded" => "proposal_superseded",
        _ => "proposal_terminal_transition",
    };
    db::query!(
        "UPDATE proposal_items
         SET open_status = NULL, outcome_status = {next_status}, outcome_reason = {outcome_reason}, updated_at = now()
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {active_payload_version_id}"
    )
    .update()
    .await?;
    let affected_item_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
           AND payload_version_id = {active_payload_version_id} AND outcome_status = {next_status}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    insert_event(
        workspace_id,
        proposal_id,
        Some(active_payload_version_id),
        None,
        actor,
        match next_status {
            "expired" => "proposal.expired",
            "cancelled" => "proposal.cancelled",
            _ => "proposal.terminal_transition",
        },
        Some(previous_status),
        Some(next_status),
        reason,
        json!({
            "affected_item_count": affected_item_count,
            "terminal_outcome_reason": outcome_reason,
            "terminal_outcome_status": next_status,
        }),
    )
    .await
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
