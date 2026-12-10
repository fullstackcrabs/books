//! Production business-rule evaluation and proposal generation.
//!
//! The PR9 pure evaluator is the only rule-semantics implementation here. SQL loads and locks
//! candidate rows/versions, but every match/conflict decision is made by `rules::evaluate_rules`.
//!
//! Lock order is workspace, business rules, generated proposals, assignment advisory fences,
//! envelopes, ingestion items, target accounts, target parties, then staging-assignment rows.
//! This composes with proposal submission/application (proposal before assignment fences,
//! items, targets, then assignment rows) and rule disablement (rule before generated-proposal
//! cancellation) without inverse ordering.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ingestion::{ActorType, IngestionActor, lock_items_in_canonical_order};
use crate::models::{
    Account, BusinessRuleVersion, IngestionItemStagingAssignment, Party, ProposalItem, Workspace, WorkspaceRole,
};
use crate::proposals::{
    NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalService, SubmitProposalInput, canonical_json,
    lock_assignment_advisory_in_canonical_order,
};
use crate::rules::{
    EvaluationContext, OutputEffect, ReviewRoute as RuleReviewRoute, RowEvaluation, RuleOrigin, RuleRowInput,
    RuleVersion, evaluate_rules,
};

const MAX_GENERATION_ITEMS: usize = 1_000;
const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
const GENERATION_HASH_DOMAIN: &str = "books.rule_generation.fingerprint.v1\0";
const EVALUATION_INPUT_HASH_DOMAIN: &str = "books.rule_evaluation.input.v1\0";
const PROVENANCE_HASH_DOMAIN: &str = "books.rule_proposal_item.provenance.v1\0";

#[derive(Debug, Clone)]
pub struct GenerateRuleProposalsInput {
    pub workspace_id: Uuid,
    pub ingestion_item_ids: Vec<Uuid>,
    /// When absent, all currently enabled versions are evaluated. Explicit versions must still be enabled.
    pub rule_version_ids: Option<Vec<Uuid>>,
    /// Drafts are the conservative default. Submission is explicit input, never an automatic side effect.
    pub submit_for_review: bool,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedRuleProposal {
    pub ingestion_item_id: Uuid,
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub status: String,
    pub payload_sha256: String,
    pub base_state_sha256: String,
    pub proposal_item_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleOverlapConflict {
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub existing_proposal_id: Uuid,
    pub existing_proposal_item_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidEffectTarget {
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub target_id: Uuid,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlreadyAppliedEffect {
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub canonical_target_key: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRuleItem {
    pub ingestion_item_id: Uuid,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleProposalGenerationOutcome {
    pub generation_batch_id: Uuid,
    pub generation_fingerprint_sha256: String,
    pub evaluation_count: usize,
    pub reused_evaluation_count: usize,
    pub generated_proposals: Vec<GeneratedRuleProposal>,
    pub overlap_conflicts: Vec<RuleOverlapConflict>,
    pub invalid_effect_targets: Vec<InvalidEffectTarget>,
    pub already_applied_effects: Vec<AlreadyAppliedEffect>,
    pub skipped_items: Vec<SkippedRuleItem>,
    #[serde(skip)]
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisableCancellationOutcome {
    pub cancelled_proposal_ids: Vec<Uuid>,
    pub cancelled_proposal_item_ids: Vec<Uuid>,
    pub skipped_mixed_proposal_item_ids: Vec<Uuid>,
    pub skipped_closed_proposal_ids: Vec<Uuid>,
}

pub struct RuleProposalService;

impl RuleProposalService {
    /// Evaluates enabled rules and creates rule-linked staged-effect proposals. This never applies effects.
    /// Must run inside `with_workspace_context`.
    pub async fn generate(
        input: GenerateRuleProposalsInput,
        actor: IngestionActor,
        role: WorkspaceRole,
    ) -> laravel::Result<RuleProposalGenerationOutcome> {
        validate_generation_input(&input)?;
        let canonical_request = canonical_generation_request(&input)?;
        lock_generation_key(input.workspace_id, &input.idempotency_key).await?;
        if let Some(existing) = find_generation_by_key(input.workspace_id, &input.idempotency_key).await? {
            return replay_generation_or_conflict(existing, &canonical_request);
        }
        validate_generation_actor(&actor, role)?;

        let workspace_id = input.workspace_id;
        crate::lock_order::lock_workspace_no_key_update(workspace_id).await?;
        let workspace: Option<Workspace> = db::query!("SELECT * FROM workspaces WHERE id = {workspace_id}")
            .select_one_as()
            .await?;
        let workspace = workspace.ok_or_else(|| laravel::Error::msg("workspace not found"))?;
        let item_ids = sorted_ids(&input.ingestion_item_ids);
        let versions = load_enabled_versions(workspace_id, input.rule_version_ids.as_deref()).await?;
        let generated_proposal_states = lock_rule_generated_proposals(workspace_id, &item_ids).await?;
        lock_generation_envelopes(workspace_id, &item_ids).await?;
        lock_assignment_advisory_in_canonical_order(workspace_id, &item_ids).await?;
        let rows = lock_and_load_generation_items(workspace_id, &item_ids).await?;
        let unlocked_assignments = load_generation_assignments(workspace_id, &item_ids).await?;
        let (mut target_account_ids, mut target_party_ids) = collect_action_target_ids(&versions)?;
        for assignment in unlocked_assignments.iter().flatten() {
            if let Some(account_id) = assignment.assigned_account_id {
                target_account_ids.insert(account_id);
            }
            if let Some(party_id) = assignment.assigned_party_id {
                target_party_ids.insert(party_id);
            }
        }
        let target_accounts = lock_and_snapshot_target_accounts(workspace_id, &target_account_ids).await?;
        let target_parties = lock_and_snapshot_target_parties(workspace_id, &target_party_ids).await?;
        let assignments = lock_and_load_generation_assignments(workspace_id, &item_ids).await?;
        let open_proposal_overlaps = load_open_overlap_fingerprint_rows(workspace_id, &item_ids).await?;
        let fingerprint_json_for = |overlaps: Vec<Value>| {
            canonical_json(&json!({
                "ingestion_items": rows.iter().map(generation_item_fingerprint_json).collect::<Vec<_>>(),
                "open_proposal_overlaps": overlaps,
                "staging_assignments": assignments.iter().map(|assignment| assignment.as_ref().map(generation_assignment_fingerprint_json)).collect::<Vec<_>>(),
                "terminal_generated_proposals": generated_proposal_states.iter().filter(|state| {
                    is_terminal_generated_proposal_status(&state.status)
                        || state.revised_payload_version_count > 0
                        || !state.terminal_item_outcomes.is_empty()
                }).map(|state| json!({
                    "proposal_id": state.proposal_id,
                    "revised_payload_version_count": state.revised_payload_version_count,
                    "status": state.status,
                    "terminal_item_outcomes": state.terminal_item_outcomes,
                })).collect::<Vec<_>>(),
                "rule_versions": versions.iter().map(|version| json!({
                    "canonical_sha256": version.canonical_sha256,
                    "rule_version_id": version.id,
                })).collect::<Vec<_>>(),
                "schema_version": "books.rule_generation.fingerprint.v1",
                "submit_for_review": input.submit_for_review,
                "target_entities": {
                    "accounts": target_accounts,
                    "parties": target_parties,
                },
                "workspace_id": workspace_id,
                "workspace_timezone": workspace.timezone,
            }))
        };
        let manual_overlaps = open_proposal_overlaps
            .iter()
            .filter(|overlap| !overlap.rule_generated)
            .map(OpenOverlapFingerprintRow::canonical_json)
            .collect::<Vec<_>>();
        // Self-created open proposals are outputs rather than overlap inputs. Exact-request batch
        // history identifies candidate generations; a candidate is valid only when recomputing the
        // fingerprint with its own outputs excluded reproduces that same fingerprint. Foreign
        // rule-generated overlaps remain inputs because they can block a semantically different run.
        let manual_overlap_json = manual_overlaps.clone();
        let all_rule_overlaps_foreign = {
            let mut overlaps = manual_overlap_json.clone();
            overlaps.extend(
                open_proposal_overlaps
                    .iter()
                    .filter(|overlap| overlap.rule_generated)
                    .map(OpenOverlapFingerprintRow::canonical_json),
            );
            overlaps
        };
        let all_foreign_fingerprint = domain_hash(
            GENERATION_HASH_DOMAIN,
            &fingerprint_json_for(all_rule_overlaps_foreign)?,
        );
        let prior_request_fingerprints = generation_fingerprints_for_request(workspace_id, &canonical_request).await?;
        let fingerprint = if prior_request_fingerprints.is_empty() {
            all_foreign_fingerprint
        } else {
            let mut fixed_point_fingerprints = Vec::new();
            for candidate in &prior_request_fingerprints {
                let mut candidate_overlap_inputs = manual_overlap_json.clone();
                candidate_overlap_inputs.extend(
                    open_proposal_overlaps
                        .iter()
                        .filter(|overlap| {
                            overlap.rule_generated
                                && generation_create_key_fingerprint(&overlap.creation_idempotency_key)
                                    != Some(candidate.as_str())
                        })
                        .map(OpenOverlapFingerprintRow::canonical_json),
                );
                let computed = domain_hash(GENERATION_HASH_DOMAIN, &fingerprint_json_for(candidate_overlap_inputs)?);
                if computed == *candidate {
                    fixed_point_fingerprints.push(computed);
                }
            }
            match fixed_point_fingerprints.len() {
                0 => all_foreign_fingerprint,
                1 => fixed_point_fingerprints.remove(0),
                _ => {
                    return Err(laravel::Error::msg(
                        "rule generation self-overlap fingerprint is ambiguous; refusing semantic replay",
                    ));
                }
            }
        };
        lock_generation_fingerprint(workspace_id, &fingerprint).await?;
        if let Some(existing) = find_generation_by_fingerprint(workspace_id, &fingerprint).await? {
            return parse_generation_outcome(&existing.result_json).map(|mut outcome| {
                outcome.idempotent_replay = true;
                outcome
            });
        }

        let context =
            EvaluationContext::new(workspace.timezone.clone()).map_err(|err| laravel::Error::msg(err.to_string()))?;
        let mut evaluator_versions = Vec::new();
        for version in &versions {
            let ast: Value = serde_json::from_str(&version.canonical_ast_json)
                .map_err(|_| laravel::Error::msg("stored canonical rule AST is invalid JSON"))?;
            evaluator_versions.push(
                RuleVersion::from_json(&ast, parse_origin(&version.rule_origin)?, version.priority)
                    .map_err(|err| laravel::Error::msg(err.to_string()))?,
            );
        }

        let mut eligible_rows = Vec::new();
        let mut skipped_items = Vec::new();
        for row in &rows {
            if row.ingestion_state != "normalized" {
                skipped_items.push(SkippedRuleItem {
                    ingestion_item_id: row.id,
                    reason: format!("ingestion_state_{}", row.ingestion_state),
                });
                continue;
            }
            if matches!(
                row.commit_state.as_str(),
                "commit_in_progress"
                    | "journal_draft_committed"
                    | "journal_post_committed"
                    | "statement_line_committed"
            ) {
                skipped_items.push(SkippedRuleItem {
                    ingestion_item_id: row.id,
                    reason: format!("commit_state_{}", row.commit_state),
                });
                continue;
            }
            eligible_rows.push(row);
        }

        let mut evaluator_rows = Vec::new();
        let mut evaluator_row_jsons = Vec::new();
        for row in &eligible_rows {
            let row_json = evaluator_row_json(row);
            evaluator_rows
                .push(RuleRowInput::from_json(&row_json).map_err(|err| laravel::Error::msg(err.to_string()))?);
            evaluator_row_jsons.push(row_json);
        }
        let batch = evaluate_rules(&evaluator_versions, &evaluator_rows, &context)
            .map_err(|err| laravel::Error::msg(err.to_string()))?;

        let rule_set = versions
            .iter()
            .map(|version| {
                json!({
                    "canonical_sha256": version.canonical_sha256,
                    "rule_version_id": version.id,
                })
            })
            .collect::<Vec<_>>();
        let mut evaluation_count = 0usize;
        let mut reused_evaluation_count = 0usize;
        let mut evaluations_by_item_hash: BTreeMap<(Uuid, String), Vec<Uuid>> = BTreeMap::new();
        let mut composed_by_item: BTreeMap<Uuid, &RowEvaluation> = BTreeMap::new();
        for (row_index, row_evaluation) in batch.rows.iter().enumerate() {
            let item_row = eligible_rows[row_index];
            composed_by_item.insert(item_row.id, row_evaluation);
            for version in &versions {
                let evaluation_input = canonical_evaluation_input_json(
                    workspace_id,
                    &workspace.timezone,
                    item_row,
                    &evaluator_row_jsons[row_index],
                    version,
                    &rule_set,
                )?;
                let input_hash = domain_hash(EVALUATION_INPUT_HASH_DOMAIN, &evaluation_input);
                let evaluation = find_or_insert_evaluation(
                    workspace_id,
                    item_row.id,
                    version,
                    row_index,
                    row_evaluation,
                    &evaluation_input,
                    &input_hash,
                )
                .await?;
                if evaluation.1 {
                    reused_evaluation_count += 1;
                }
                evaluation_count += 1;
                evaluations_by_item_hash
                    .entry((item_row.id, version.canonical_sha256.clone()))
                    .or_default()
                    .push(evaluation.0);
            }
        }

        let assignments_by_item = item_ids
            .iter()
            .copied()
            .zip(assignments.iter())
            .collect::<BTreeMap<_, _>>();
        let mut generated_proposals = Vec::new();
        let mut overlap_conflicts = Vec::new();
        let mut invalid_effect_targets = Vec::new();
        let mut already_applied_effects = Vec::new();
        for row in &eligible_rows {
            let Some(row_evaluation) = composed_by_item.get(&row.id).copied() else {
                continue;
            };
            if row_evaluation.effects.is_empty() {
                continue;
            }
            let mut effects = Vec::new();
            let mut effect_sources = Vec::new();
            for effect in &row_evaluation.effects {
                let assignment = assignments_by_item
                    .get(&row.id)
                    .and_then(|assignment| assignment.as_ref());
                let already_applied = effect_already_applied(row, assignment, effect)?;
                if already_applied {
                    already_applied_effects.push(AlreadyAppliedEffect {
                        ingestion_item_id: row.id,
                        action_family: effect.action_family.as_str().into(),
                        canonical_target_key: effect.canonical_target_key.clone(),
                        reason: "already_applied".into(),
                    });
                }
                let invalid = invalid_effect_target(workspace_id, row.id, effect).await?;
                let has_invalid_target = invalid.is_some();
                if let Some(invalid) = invalid {
                    invalid_effect_targets.push(invalid);
                }
                let overlap = find_open_overlap(workspace_id, row.id, effect.action_family.as_str()).await?;
                let has_overlap = overlap.is_some();
                if let Some(conflict) = overlap {
                    overlap_conflicts.push(conflict);
                }
                if already_applied || has_invalid_target || has_overlap {
                    continue;
                }
                effects.push(proposal_effect_input(row.id, effect)?);
                effect_sources.push(effect);
            }
            if effects.is_empty() {
                continue;
            }

            let distinct_versions = effect_sources
                .iter()
                .flat_map(|effect| effect.rule_version_hashes.iter())
                .flat_map(|hash| {
                    versions
                        .iter()
                        .filter(|version| version.canonical_sha256 == **hash)
                        .map(|version| version.id)
                })
                .collect::<BTreeSet<_>>();
            let proposal_rule_version_id =
                (distinct_versions.len() == 1).then(|| distinct_versions.iter().next().copied().unwrap());
            let create_key = derivation_key(&fingerprint, row.id, "create");
            let created = ProposalService::create_draft(
                NewProposalInput {
                    workspace_id,
                    proposal_type: "staged_row_effects".into(),
                    idempotency_key: create_key,
                    effects,
                    agent_provenance: None,
                    rule_version_id: proposal_rule_version_id,
                    simulation_id: None,
                },
                actor,
            )
            .await?;
            let mut status = created.status.clone();
            if input.submit_for_review {
                let submit_key = derivation_key(&fingerprint, row.id, "submit");
                let submitted = ProposalService::submit(
                    SubmitProposalInput {
                        workspace_id,
                        proposal_id: created.proposal_id,
                        expected_payload_sha256: created.payload_sha256.clone(),
                        expected_base_state_sha256: created.base_state_sha256.clone(),
                        idempotency_key: submit_key,
                    },
                    actor,
                )
                .await?;
                status = submitted.status;
            }

            let proposal_items: Vec<ProposalItem> = db::query!(
                "SELECT * FROM proposal_items
                 WHERE workspace_id = {workspace_id} AND proposal_id = {created.proposal_id}
                   AND payload_version_id = {created.payload_version_id}
                 ORDER BY ingestion_item_id, action_family"
            )
            .select_as()
            .await?;
            for proposal_item in &proposal_items {
                let Some(effect) = effect_sources
                    .iter()
                    .find(|effect| effect.action_family.as_str() == proposal_item.action_family)
                else {
                    return Err(laravel::Error::msg(
                        "rule proposal generation lost proposal item/effect correspondence",
                    ));
                };
                insert_rule_proposal_links(
                    workspace_id,
                    created.proposal_id,
                    proposal_item,
                    effect,
                    &versions,
                    &evaluations_by_item_hash,
                    actor,
                )
                .await?;
            }
            generated_proposals.push(GeneratedRuleProposal {
                ingestion_item_id: row.id,
                proposal_id: created.proposal_id,
                payload_version_id: created.payload_version_id,
                status,
                payload_sha256: created.payload_sha256,
                base_state_sha256: created.base_state_sha256,
                proposal_item_ids: proposal_items.iter().map(|item| item.id).collect(),
            });
        }

        let generation_batch_id = str::uuid();
        let mut outcome = RuleProposalGenerationOutcome {
            generation_batch_id,
            generation_fingerprint_sha256: fingerprint.clone(),
            evaluation_count,
            reused_evaluation_count,
            generated_proposals,
            overlap_conflicts,
            invalid_effect_targets,
            already_applied_effects,
            skipped_items,
            idempotent_replay: false,
        };
        insert_generation_batch(
            workspace_id,
            generation_batch_id,
            &input.idempotency_key,
            &fingerprint,
            &canonical_request,
            &outcome,
            actor,
        )
        .await?;
        outcome.idempotent_replay = false;
        Ok(outcome)
    }

    /// Conservatively cancels unapproved draft/pending proposals whose rule provenance is solely
    /// the disabled logical rule across any of its versions. Mixed-provenance and explicitly
    /// approved proposals are left intact.
    pub async fn cancel_open_proposals_for_disabled_version(
        workspace_id: Uuid,
        rule_version_id: Uuid,
        actor: IngestionActor,
    ) -> laravel::Result<DisableCancellationOutcome> {
        let disabled_rule_id: Option<Uuid> = db::query!(
            "SELECT rule_id FROM business_rule_versions WHERE workspace_id = {workspace_id} AND id = {rule_version_id}"
        )
        .scalar()
        .await?;
        let disabled_rule_id = disabled_rule_id
            .ok_or_else(|| laravel::Error::msg("disabled rule version not found for proposal cancellation"))?;
        let proposal_ids: Vec<Uuid> = db::query!(
            "SELECT DISTINCT rpi.proposal_id FROM rule_proposal_items rpi
             INNER JOIN business_rule_versions brv
               ON brv.workspace_id = rpi.workspace_id AND brv.id = rpi.rule_version_id
             WHERE rpi.workspace_id = {workspace_id} AND brv.rule_id = {disabled_rule_id}
             ORDER BY rpi.proposal_id"
        )
        .select_as()
        .await?;
        let mut cancelled_proposals = Vec::new();
        let mut cancelled_items = Vec::new();
        let mut mixed_items = Vec::new();
        let mut closed = Vec::new();
        for proposal_id in proposal_ids {
            let status: Option<String> = db::query!(
                "SELECT status FROM proposals WHERE workspace_id = {workspace_id} AND id = {proposal_id} FOR UPDATE"
            )
            .scalar()
            .await?;
            let Some(status) = status else {
                continue;
            };
            if !matches!(status.as_str(), "draft" | "pending_review") {
                closed.push(proposal_id);
                continue;
            }

            let item_rows: Vec<ProposalItem> = db::query!(
                "SELECT * FROM proposal_items
                 WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
                 ORDER BY ingestion_item_id, action_family, id"
            )
            .select_as()
            .await?;
            let link_rows: Vec<(Uuid, Uuid)> = db::query!(
                "SELECT rpi.proposal_item_id, brv.rule_id FROM rule_proposal_items rpi
                 INNER JOIN business_rule_versions brv
                   ON brv.workspace_id = rpi.workspace_id AND brv.id = rpi.rule_version_id
                 WHERE rpi.workspace_id = {workspace_id} AND rpi.proposal_id = {proposal_id}
                 ORDER BY rpi.proposal_item_id, brv.rule_id"
            )
            .select()
            .await?
            .into_iter()
            .map(|row| {
                let proposal_item_id: Uuid = row.try_get("proposal_item_id")?;
                let rule_id: Uuid = row.try_get("rule_id")?;
                Ok((proposal_item_id, rule_id))
            })
            .collect::<laravel::Result<Vec<_>>>()?;
            let mut rules_by_item: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
            for (proposal_item_id, linked_rule_id) in link_rows {
                rules_by_item
                    .entry(proposal_item_id)
                    .or_default()
                    .insert(linked_rule_id);
            }
            let sole_items = item_rows
                .iter()
                .filter(|item| {
                    item.outcome_status.is_none()
                        && rules_by_item
                            .get(&item.id)
                            .is_some_and(|rule_ids| rule_ids.len() == 1 && rule_ids.contains(&disabled_rule_id))
                })
                .map(|item| item.id)
                .collect::<Vec<_>>();
            let cancellable_open_items = item_rows
                .iter()
                .filter(|item| item.outcome_status.is_none())
                .map(|item| item.id)
                .collect::<Vec<_>>();

            if !cancellable_open_items.is_empty() && sole_items.len() == cancellable_open_items.len() {
                ProposalService::cancel_before_approval_with_item_outcome_reason(
                    workspace_id,
                    proposal_id,
                    actor,
                    Some("source_rule_disabled".into()),
                    Some("source_rule_disabled"),
                )
                .await?;
                cancelled_proposals.push(proposal_id);
                cancelled_items.extend(sole_items);
                continue;
            }

            for item in &item_rows {
                if item.outcome_status.is_some() {
                    continue;
                }
                let sole = rules_by_item
                    .get(&item.id)
                    .is_some_and(|rule_ids| rule_ids.len() == 1 && rule_ids.contains(&disabled_rule_id));
                if !sole {
                    mixed_items.push(item.id);
                    continue;
                }
                let reason = "source_rule_disabled";
                let outcome_status = "cancelled";
                let item_id = item.id;
                db::query!(
                    "UPDATE proposal_items
                     SET open_status = NULL, outcome_status = {outcome_status}, outcome_reason = {reason}, updated_at = now()
                     WHERE workspace_id = {workspace_id} AND id = {item_id} AND outcome_status IS NULL"
                )
                .update()
                .await?;
                let event_id = str::uuid();
                let actor_type = actor.actor_type.as_str();
                let actor_user_id = actor.user_id;
                let correlation_id = actor.correlation_id;
                let metadata = json!({
                    "source_rule_id": disabled_rule_id,
                    "source_rule_version_id": rule_version_id,
                    "cancellation_scope": "proposal_item",
                });
                db::query!(
                    "INSERT INTO proposal_events (
                         id, workspace_id, proposal_id, payload_version_id, proposal_item_id,
                         actor_type, actor_user_id, event_type, previous_status, next_status,
                         reason, metadata, correlation_id
                     ) VALUES (
                         {event_id}, {workspace_id}, {proposal_id}, {item.payload_version_id}, {item_id},
                         {actor_type}, {actor_user_id}, 'proposal_item.cancelled', NULL, NULL,
                         {reason}, {metadata}, {correlation_id}
                     )"
                )
                .insert()
                .await?;
                cancelled_items.push(item_id);
            }
        }
        Ok(DisableCancellationOutcome {
            cancelled_proposal_ids: cancelled_proposals,
            cancelled_proposal_item_ids: cancelled_items,
            skipped_mixed_proposal_item_ids: mixed_items,
            skipped_closed_proposal_ids: closed,
        })
    }
}

#[derive(db::FromRow)]
struct GenerationBatchRow {
    canonical_request_json: String,
    result_json: Value,
}

#[derive(db::FromRow)]
struct GenerationItemRow {
    id: Uuid,
    version: i32,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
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

fn validate_generation_input(input: &GenerateRuleProposalsInput) -> laravel::Result<()> {
    if input.idempotency_key.is_empty() || input.idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(laravel::Error::msg(
            "rule generation idempotency key must be 1..256 bytes",
        ));
    }
    if input.ingestion_item_ids.is_empty() {
        return Err(laravel::Error::msg(
            "rule generation requires at least one ingestion item",
        ));
    }
    if input.ingestion_item_ids.len() > MAX_GENERATION_ITEMS {
        return Err(laravel::Error::msg(
            "rule generation exceeds maximum 1000 ingestion items",
        ));
    }
    let ids = input.ingestion_item_ids.iter().collect::<BTreeSet<_>>();
    if ids.len() != input.ingestion_item_ids.len() {
        return Err(laravel::Error::msg("rule generation ingestion item IDs must be unique"));
    }
    if let Some(rule_ids) = &input.rule_version_ids {
        if rule_ids.is_empty() {
            return Err(laravel::Error::msg(
                "explicit rule generation rule version list must not be empty",
            ));
        }
        let unique = rule_ids.iter().collect::<BTreeSet<_>>();
        if unique.len() != rule_ids.len() {
            return Err(laravel::Error::msg("rule generation rule version IDs must be unique"));
        }
    }
    Ok(())
}

fn validate_generation_actor(actor: &IngestionActor, role: WorkspaceRole) -> laravel::Result<()> {
    match actor.actor_type {
        ActorType::User if actor.user_id.is_some() && role.can_draft_journals() => Ok(()),
        ActorType::System | ActorType::Job => Ok(()),
        ActorType::Agent => Err(laravel::Error::msg(
            "rule_proposal_generation_forbidden: agents cannot directly generate production proposals",
        )),
        ActorType::User => Err(laravel::Error::msg(
            "rule_proposal_generation_forbidden: current workspace role cannot generate rule proposals",
        )),
    }
}

fn canonical_generation_request(input: &GenerateRuleProposalsInput) -> laravel::Result<String> {
    canonical_json(&json!({
        "ingestion_item_ids": sorted_ids(&input.ingestion_item_ids),
        "operation": "generate_rule_proposals",
        "rule_version_ids": input.rule_version_ids.as_ref().map(|ids| sorted_ids(ids)),
        "schema_version": "books.rule_generation.request.v1",
        "submit_for_review": input.submit_for_review,
    }))
}

async fn lock_generation_key(workspace_id: Uuid, key: &str) -> laravel::Result<()> {
    let lock_key = format!("rule-generation-key:{workspace_id}:{key}");
    db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
        .statement()
        .await?;
    Ok(())
}

async fn lock_generation_fingerprint(workspace_id: Uuid, fingerprint: &str) -> laravel::Result<()> {
    let lock_key = format!("rule-generation-fingerprint:{workspace_id}:{fingerprint}");
    db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
        .statement()
        .await?;
    Ok(())
}

async fn generation_fingerprints_for_request(
    workspace_id: Uuid,
    canonical_request: &str,
) -> laravel::Result<BTreeSet<String>> {
    let fingerprints: Vec<String> = db::query!(
        "SELECT generation_fingerprint_sha256 FROM rule_generation_batches
         WHERE workspace_id = {workspace_id} AND canonical_request_json = {canonical_request}
         ORDER BY generation_fingerprint_sha256"
    )
    .select_as()
    .await?;
    Ok(fingerprints.into_iter().collect())
}

async fn find_generation_by_key(workspace_id: Uuid, key: &str) -> laravel::Result<Option<GenerationBatchRow>> {
    db::query!(
        "SELECT canonical_request_json, result_json FROM rule_generation_batches
         WHERE workspace_id = {workspace_id} AND idempotency_key = {key}"
    )
    .select_one_as()
    .await
}

async fn find_generation_by_fingerprint(
    workspace_id: Uuid,
    fingerprint: &str,
) -> laravel::Result<Option<GenerationBatchRow>> {
    db::query!(
        "SELECT canonical_request_json, result_json FROM rule_generation_batches
         WHERE workspace_id = {workspace_id} AND generation_fingerprint_sha256 = {fingerprint}"
    )
    .select_one_as()
    .await
}

fn replay_generation_or_conflict(
    existing: GenerationBatchRow,
    canonical_request: &str,
) -> laravel::Result<RuleProposalGenerationOutcome> {
    if existing.canonical_request_json != canonical_request {
        return Err(laravel::Error::msg(
            "rule_generation_idempotency_conflict: idempotency key was already used with a different request",
        ));
    }
    parse_generation_outcome(&existing.result_json).map(|mut outcome| {
        outcome.idempotent_replay = true;
        outcome
    })
}

fn parse_generation_outcome(value: &Value) -> laravel::Result<RuleProposalGenerationOutcome> {
    serde_json::from_value(value.clone()).map_err(laravel::Error::from)
}

async fn insert_generation_batch(
    workspace_id: Uuid,
    id: Uuid,
    key: &str,
    fingerprint: &str,
    canonical_request: &str,
    outcome: &RuleProposalGenerationOutcome,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let result_json = serde_json::to_value(outcome).map_err(laravel::Error::from)?;
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let correlation_id = actor.correlation_id;
    db::query!(
        "INSERT INTO rule_generation_batches (
             id, workspace_id, idempotency_key, generation_fingerprint_sha256,
             canonical_request_json, result_json, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {key}, {fingerprint}, {canonical_request}, {result_json},
             {actor_type}, {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

async fn load_enabled_versions(
    workspace_id: Uuid,
    explicit_ids: Option<&[Uuid]>,
) -> laravel::Result<Vec<BusinessRuleVersion>> {
    let ids = explicit_ids.map(sorted_ids);
    if let Some(ids) = &ids {
        for version_id in ids {
            let rule_id: Option<Uuid> = db::query!(
                "SELECT rule_id FROM business_rule_versions WHERE workspace_id = {workspace_id} AND id = {version_id}"
            )
            .scalar()
            .await?;
            let Some(rule_id) = rule_id else {
                return Err(laravel::Error::msg(format!(
                    "business rule version {version_id} not found for generation"
                )));
            };
            db::query!(
                "SELECT id FROM business_rules WHERE workspace_id = {workspace_id} AND id = {rule_id} FOR UPDATE"
            )
            .statement()
            .await?;
            let enabled: Option<Uuid> = db::query!(
                "SELECT current_enabled_version_id FROM business_rules
                 WHERE workspace_id = {workspace_id} AND id = {rule_id} AND status = 'enabled'"
            )
            .scalar()
            .await?;
            if enabled != Some(*version_id) {
                return Err(laravel::Error::msg(format!(
                    "rule_proposal_generation_inactive_rule: business rule version {version_id} is not currently enabled"
                )));
            }
        }
        let mut versions = Vec::new();
        for version_id in ids {
            let version: Option<BusinessRuleVersion> = db::query!(
                "SELECT * FROM business_rule_versions WHERE workspace_id = {workspace_id} AND id = {version_id}"
            )
            .select_one_as()
            .await?;
            versions.push(version.ok_or_else(|| laravel::Error::msg("enabled business rule version missing"))?);
        }
        return Ok(versions);
    }

    db::query!(
        "SELECT brv.* FROM business_rule_versions brv
         INNER JOIN business_rules br
           ON br.workspace_id = brv.workspace_id AND br.id = brv.rule_id
         WHERE brv.workspace_id = {workspace_id}
           AND br.status = 'enabled'
           AND br.current_enabled_version_id = brv.id
         ORDER BY brv.id
         FOR UPDATE OF br"
    )
    .select_as()
    .await
}

async fn lock_generation_envelopes(workspace_id: Uuid, item_ids: &[Uuid]) -> laravel::Result<()> {
    let mut envelope_ids = BTreeSet::new();
    for item_id in item_ids {
        let envelope_id: Option<Uuid> = db::query!(
            "SELECT envelope_id FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id}"
        )
        .scalar()
        .await?;
        let Some(envelope_id) = envelope_id else {
            return Err(laravel::Error::msg(format!(
                "ingestion item {item_id} not found for rule generation"
            )));
        };
        envelope_ids.insert(envelope_id);
    }
    for envelope_id in envelope_ids {
        db::query!(
            "SELECT id FROM ingestion_envelopes WHERE workspace_id = {workspace_id} AND id = {envelope_id} FOR UPDATE"
        )
        .statement()
        .await?;
    }
    Ok(())
}

async fn lock_and_load_generation_items(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<Vec<GenerationItemRow>> {
    lock_items_in_canonical_order(workspace_id, item_ids.iter().copied()).await?;
    let mut rows = Vec::new();
    for item_id in item_ids {
        let row: Option<GenerationItemRow> = db::query!(
            "SELECT i.id, i.version, i.ingestion_state, i.review_state, i.commit_state,
                    i.transaction_date, i.description_normalized, i.reference_normalized, i.strong_reference,
                    i.amount, i.currency_code, i.direction,
                    e.source_channel, e.target_kind, e.financial_account_id, e.envelope_version
             FROM ingestion_items i
             INNER JOIN ingestion_envelopes e
               ON e.workspace_id = i.workspace_id AND e.id = i.envelope_id
             WHERE i.workspace_id = {workspace_id} AND i.id = {item_id}"
        )
        .select_one_as()
        .await?;
        rows.push(row.ok_or_else(|| laravel::Error::msg("generation ingestion item missing after lock"))?);
    }
    Ok(rows)
}

fn collect_action_target_ids(versions: &[BusinessRuleVersion]) -> laravel::Result<(BTreeSet<Uuid>, BTreeSet<Uuid>)> {
    let mut account_ids = BTreeSet::new();
    let mut party_ids = BTreeSet::new();
    for version in versions {
        let ast: Value = serde_json::from_str(&version.canonical_ast_json).map_err(laravel::Error::from)?;
        let actions = ast
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| laravel::Error::msg("stored canonical rule AST missing actions"))?;
        for action in actions {
            if let Some(raw) = action.get("target_account_id").and_then(Value::as_str) {
                account_ids.insert(
                    Uuid::from_str(raw)
                        .map_err(|_| laravel::Error::msg("stored rule action has invalid target_account_id"))?,
                );
            }
            if let Some(raw) = action.get("target_party_id").and_then(Value::as_str) {
                party_ids.insert(
                    Uuid::from_str(raw)
                        .map_err(|_| laravel::Error::msg("stored rule action has invalid target_party_id"))?,
                );
            }
        }
    }
    Ok((account_ids, party_ids))
}

async fn load_generation_assignments(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<Vec<Option<IngestionItemStagingAssignment>>> {
    let mut assignments = Vec::new();
    for item_id in item_ids {
        let assignment: Option<IngestionItemStagingAssignment> = db::query!(
            "SELECT * FROM ingestion_item_staging_assignments
             WHERE workspace_id = {workspace_id} AND item_id = {item_id}"
        )
        .select_one_as()
        .await?;
        assignments.push(assignment);
    }
    Ok(assignments)
}

async fn lock_and_load_generation_assignments(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<Vec<Option<IngestionItemStagingAssignment>>> {
    let mut assignments = Vec::new();
    for item_id in item_ids {
        let assignment: Option<IngestionItemStagingAssignment> = db::query!(
            "SELECT * FROM ingestion_item_staging_assignments
             WHERE workspace_id = {workspace_id} AND item_id = {item_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        assignments.push(assignment);
    }
    Ok(assignments)
}

fn generation_assignment_fingerprint_json(assignment: &IngestionItemStagingAssignment) -> Value {
    let mut tags = assignment
        .tags
        .as_array()
        .map(|tags| {
            tags.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    tags.sort();
    json!({
        "assigned_account_id": assignment.assigned_account_id,
        "assigned_party_id": assignment.assigned_party_id,
        "assignment_version": assignment.assignment_version,
        "ingestion_item_id": assignment.item_id,
        "tags": tags,
        "updated_at": assignment.updated_at.to_string(),
    })
}

fn is_terminal_generated_proposal_status(status: &str) -> bool {
    matches!(
        status,
        "rejected" | "expired" | "stale" | "applied" | "partially_applied" | "failed" | "cancelled" | "superseded"
    )
}

struct GeneratedProposalState {
    proposal_id: Uuid,
    status: String,
    revised_payload_version_count: i64,
    terminal_item_outcomes: Vec<Value>,
}

async fn lock_rule_generated_proposals(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<Vec<GeneratedProposalState>> {
    let mut proposal_ids = BTreeSet::new();
    for item_id in item_ids {
        let ids: Vec<Uuid> = db::query!(
            "SELECT DISTINCT proposal_id FROM rule_proposal_items
             WHERE workspace_id = {workspace_id} AND ingestion_item_id = {item_id}
             ORDER BY proposal_id"
        )
        .select_as()
        .await?;
        proposal_ids.extend(ids);
    }
    let mut states = Vec::new();
    for proposal_id in proposal_ids {
        let status: Option<String> = db::query!(
            "SELECT status FROM proposals WHERE workspace_id = {workspace_id} AND id = {proposal_id} FOR UPDATE"
        )
        .scalar()
        .await?;
        if let Some(status) = status {
            let payload_version_count: i64 = db::query!(
                "SELECT COUNT(*) FROM proposal_payload_versions WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let outcome_rows = db::query!(
                "SELECT DISTINCT pi.id, pi.outcome_status, pi.outcome_reason
                 FROM proposal_items pi
                 INNER JOIN rule_proposal_items rpi
                   ON rpi.workspace_id = pi.workspace_id
                  AND rpi.proposal_id = pi.proposal_id
                  AND rpi.proposal_item_id = pi.id
                 WHERE pi.workspace_id = {workspace_id} AND pi.proposal_id = {proposal_id}
                   AND pi.outcome_status IS NOT NULL
                 ORDER BY pi.id"
            )
            .select()
            .await?;
            let mut terminal_item_outcomes = Vec::new();
            for row in outcome_rows {
                let outcome_reason: Option<String> = row.try_get("outcome_reason")?;
                let outcome_status: Option<String> = row.try_get("outcome_status")?;
                let proposal_item_id: Uuid = row.try_get("id")?;
                terminal_item_outcomes.push(json!({
                    "outcome_reason": outcome_reason,
                    "outcome_status": outcome_status,
                    "proposal_item_id": proposal_item_id,
                }));
            }
            states.push(GeneratedProposalState {
                proposal_id,
                status,
                revised_payload_version_count: payload_version_count.saturating_sub(1),
                terminal_item_outcomes,
            });
        }
    }
    Ok(states)
}

fn effect_already_applied(
    row: &GenerationItemRow,
    assignment: Option<&IngestionItemStagingAssignment>,
    effect: &OutputEffect,
) -> laravel::Result<bool> {
    Ok(match effect.action_family.as_str() {
        "assign_category" => {
            assignment.and_then(|assignment| assignment.assigned_account_id) == effect.target_account_id
        }
        "assign_party" => assignment.and_then(|assignment| assignment.assigned_party_id) == effect.target_party_id,
        "add_tag" => {
            let Some(assignment) = assignment else {
                return Ok(false);
            };
            let existing = assignment
                .tags
                .as_array()
                .ok_or_else(|| laravel::Error::msg("staging assignment tags must be an array"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| laravel::Error::msg("staging assignment tags must be strings"))
                })
                .collect::<laravel::Result<BTreeSet<_>>>()?;
            !effect.tags.is_empty() && effect.tags.iter().all(|tag| existing.contains(tag))
        }
        "route_review" => effect
            .target_review_state
            .is_some_and(|target| row.review_state == target.as_str()),
        _ => false,
    })
}

struct OpenOverlapFingerprintRow {
    ingestion_item_id: Uuid,
    proposal_id: Uuid,
    proposal_item_id: Uuid,
    action_family: String,
    open_status: Option<String>,
    outcome_status: Option<String>,
    creation_idempotency_key: String,
    rule_generated: bool,
}

impl OpenOverlapFingerprintRow {
    fn canonical_json(&self) -> Value {
        json!({
            "action_family": self.action_family,
            "ingestion_item_id": self.ingestion_item_id,
            "open_status": self.open_status,
            "outcome_status": self.outcome_status,
            "proposal_id": self.proposal_id,
            "proposal_item_id": self.proposal_item_id,
        })
    }
}

async fn load_open_overlap_fingerprint_rows(
    workspace_id: Uuid,
    item_ids: &[Uuid],
) -> laravel::Result<Vec<OpenOverlapFingerprintRow>> {
    let mut overlaps = Vec::new();
    for item_id in item_ids {
        let rows = db::query!(
            "SELECT pi.proposal_id, pi.id, pi.action_family, pi.open_status, pi.outcome_status,
                    p.creation_idempotency_key,
                    EXISTS(
                        SELECT 1 FROM rule_proposal_items rpi
                        WHERE rpi.workspace_id = pi.workspace_id
                          AND rpi.proposal_id = pi.proposal_id
                          AND rpi.proposal_item_id = pi.id
                    ) AS rule_generated
             FROM proposal_items pi
             INNER JOIN proposals p
               ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
             WHERE pi.workspace_id = {workspace_id} AND pi.ingestion_item_id = {item_id} AND pi.open_status IS NOT NULL
             ORDER BY pi.action_family, pi.id"
        )
        .select()
        .await?;
        for row in rows {
            overlaps.push(OpenOverlapFingerprintRow {
                ingestion_item_id: *item_id,
                proposal_id: row.try_get("proposal_id")?,
                proposal_item_id: row.try_get("id")?,
                action_family: row.try_get("action_family")?,
                open_status: row.try_get("open_status")?,
                outcome_status: row.try_get("outcome_status")?,
                creation_idempotency_key: row.try_get("creation_idempotency_key")?,
                rule_generated: row.try_get("rule_generated")?,
            });
        }
    }
    Ok(overlaps)
}

async fn lock_and_snapshot_target_accounts(
    workspace_id: Uuid,
    account_ids: &BTreeSet<Uuid>,
) -> laravel::Result<Vec<Value>> {
    let mut snapshots = Vec::new();
    for account_id in account_ids {
        let account: Option<Account> =
            db::query!("SELECT * FROM accounts WHERE workspace_id = {workspace_id} AND id = {account_id} FOR UPDATE")
                .select_one_as()
                .await?;
        snapshots.push(account.map_or_else(
            || json!({"account_id": account_id, "exists": false}),
            |account| {
                json!({
                    "account_id": account.id,
                    "account_number": account.account_number,
                    "account_type": account.account_type,
                    "currency_code": account.currency_code,
                    "exists": true,
                    "is_active": account.is_active,
                    "name": account.name,
                    "normal_balance": account.normal_balance,
                    "updated_at": account.updated_at.to_string(),
                })
            },
        ));
    }
    Ok(snapshots)
}

async fn lock_and_snapshot_target_parties(
    workspace_id: Uuid,
    party_ids: &BTreeSet<Uuid>,
) -> laravel::Result<Vec<Value>> {
    let mut snapshots = Vec::new();
    for party_id in party_ids {
        let party: Option<Party> =
            db::query!("SELECT * FROM parties WHERE workspace_id = {workspace_id} AND id = {party_id} FOR UPDATE")
                .select_one_as()
                .await?;
        snapshots.push(party.map_or_else(
            || json!({"exists": false, "party_id": party_id}),
            |party| {
                json!({
                    "exists": true,
                    "is_active": party.is_active,
                    "name": party.name,
                    "party_id": party.id,
                    "party_type": party.party_type,
                    "updated_at": party.updated_at.to_string(),
                })
            },
        ));
    }
    Ok(snapshots)
}

fn generation_item_fingerprint_json(row: &GenerationItemRow) -> Value {
    json!({
        "commit_state": row.commit_state,
        "envelope_version": row.envelope_version,
        "ingestion_item_id": row.id,
        "ingestion_state": row.ingestion_state,
        "item_version": row.version,
        "review_state": row.review_state,
        "row": evaluator_row_json(row),
    })
}

fn evaluator_row_json(row: &GenerationItemRow) -> Value {
    json!({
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
    })
}

fn canonical_evaluation_input_json(
    workspace_id: Uuid,
    workspace_timezone: &str,
    item: &GenerationItemRow,
    row: &Value,
    version: &BusinessRuleVersion,
    rule_set: &[Value],
) -> laravel::Result<String> {
    canonical_json(&json!({
        "evaluator_version": 1,
        "ingestion_item_id": item.id,
        "item_version": item.version,
        "normalizer_version": 1,
        "row": row,
        "rule_set": rule_set,
        "rule_version_hash": version.canonical_sha256,
        "rule_version_id": version.id,
        "schema_version": 1,
        "workspace_id": workspace_id,
        "workspace_timezone": workspace_timezone,
    }))
}

async fn find_or_insert_evaluation(
    workspace_id: Uuid,
    item_id: Uuid,
    version: &BusinessRuleVersion,
    row_index: usize,
    row_evaluation: &RowEvaluation,
    evaluation_input: &str,
    input_hash: &str,
) -> laravel::Result<(Uuid, bool)> {
    let existing: Option<Uuid> = db::query!(
        "SELECT id FROM rule_evaluations
         WHERE workspace_id = {workspace_id} AND simulation_id IS NULL
           AND rule_version_id = {version.id} AND ingestion_item_id = {item_id}
           AND evaluation_input_sha256 = {input_hash}"
    )
    .scalar()
    .await?;
    if let Some(id) = existing {
        return Ok((id, true));
    }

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
    let id = str::uuid();
    let version_id = version.id;
    let input_json: Value = serde_json::from_str(evaluation_input).map_err(laravel::Error::from)?;
    db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {id}, {workspace_id}, NULL, {version_id}, {item_id},
             {outcome}, {output}, 1, 1, 1, {input_json}, {input_hash}
         )"
    )
    .insert()
    .await?;
    Ok((id, false))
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
        .map(|candidate| {
            json!({
                "action_family": candidate.action_family.as_str(),
                "canonical_target_key": candidate.canonical_target_key,
                "rule_version_hash": candidate.rule_version_hash,
                "tags": candidate.tags,
                "target_account_id": candidate.target_account_id,
                "target_party_id": candidate.target_party_id,
                "target_review_state": candidate.target_review_state.map(RuleReviewRoute::as_str),
            })
        })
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

fn output_effect_json(effect: &OutputEffect) -> Value {
    json!({
        "action_family": effect.action_family.as_str(),
        "canonical_target_key": effect.canonical_target_key,
        "rule_version_hashes": effect.rule_version_hashes,
        "tags": effect.tags,
        "target_account_id": effect.target_account_id,
        "target_party_id": effect.target_party_id,
        "target_review_state": effect.target_review_state.map(RuleReviewRoute::as_str),
    })
}

fn proposal_effect_input(item_id: Uuid, effect: &OutputEffect) -> laravel::Result<ProposalEffectInput> {
    let family = match effect.action_family.as_str() {
        "assign_category" => ProposalActionFamily::AssignCategory,
        "assign_party" => ProposalActionFamily::AssignParty,
        "add_tag" => ProposalActionFamily::AddTag,
        "route_review" => ProposalActionFamily::RouteReview,
        other => {
            return Err(laravel::Error::msg(format!(
                "rule action family {other} cannot generate low-risk proposals"
            )));
        }
    };
    let review_route = effect.target_review_state.map(|state| match state {
        RuleReviewRoute::Unreviewed => crate::proposals::ReviewRoute::Unreviewed,
        RuleReviewRoute::NeedsReview => crate::proposals::ReviewRoute::NeedsReview,
        RuleReviewRoute::Ready => crate::proposals::ReviewRoute::Ready,
    });
    Ok(ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: family,
        target_account_id: effect.target_account_id,
        target_party_id: effect.target_party_id,
        tags: effect.tags.clone(),
        review_route,
    })
}

async fn invalid_effect_target(
    workspace_id: Uuid,
    item_id: Uuid,
    effect: &OutputEffect,
) -> laravel::Result<Option<InvalidEffectTarget>> {
    let (target_id, table) = match effect.action_family.as_str() {
        "assign_category" => (effect.target_account_id, "accounts"),
        "assign_party" => (effect.target_party_id, "parties"),
        _ => (None, ""),
    };
    let Some(target_id) = target_id else {
        return Ok(None);
    };
    let active = match table {
        "accounts" => {
            db::query!("SELECT is_active FROM accounts WHERE workspace_id = {workspace_id} AND id = {target_id}")
                .scalar::<bool>()
                .await?
        }
        "parties" => {
            db::query!("SELECT is_active FROM parties WHERE workspace_id = {workspace_id} AND id = {target_id}")
                .scalar::<bool>()
                .await?
        }
        _ => None,
    };
    Ok(match active {
        Some(true) => None,
        Some(false) => Some(InvalidEffectTarget {
            ingestion_item_id: item_id,
            action_family: effect.action_family.as_str().into(),
            target_id,
            reason: "target_inactive".into(),
        }),
        None => Some(InvalidEffectTarget {
            ingestion_item_id: item_id,
            action_family: effect.action_family.as_str().into(),
            target_id,
            reason: "target_not_found".into(),
        }),
    })
}

async fn find_open_overlap(
    workspace_id: Uuid,
    item_id: Uuid,
    action_family: &str,
) -> laravel::Result<Option<RuleOverlapConflict>> {
    #[derive(db::FromRow)]
    struct OverlapRow {
        proposal_id: Uuid,
        id: Uuid,
    }
    let row: Option<OverlapRow> = db::query!(
        "SELECT proposal_id, id FROM proposal_items
         WHERE workspace_id = {workspace_id} AND ingestion_item_id = {item_id}
           AND action_family = {action_family} AND open_status IS NOT NULL
         ORDER BY id
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    Ok(row.map(|row| RuleOverlapConflict {
        ingestion_item_id: item_id,
        action_family: action_family.into(),
        existing_proposal_id: row.proposal_id,
        existing_proposal_item_id: row.id,
    }))
}

async fn insert_rule_proposal_links(
    workspace_id: Uuid,
    proposal_id: Uuid,
    proposal_item: &ProposalItem,
    effect: &OutputEffect,
    versions: &[BusinessRuleVersion],
    evaluations_by_item_hash: &BTreeMap<(Uuid, String), Vec<Uuid>>,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let intended_diff = output_effect_json(effect);
    for hash in &effect.rule_version_hashes {
        let Some(evaluation_ids) = evaluations_by_item_hash.get(&(proposal_item.ingestion_item_id, hash.clone()))
        else {
            return Err(laravel::Error::msg(
                "rule proposal generation missing evaluation provenance",
            ));
        };
        let version_ids = versions
            .iter()
            .filter(|version| version.canonical_sha256 == *hash)
            .map(|version| version.id)
            .collect::<Vec<_>>();
        if version_ids.len() != evaluation_ids.len() {
            return Err(laravel::Error::msg(
                "rule proposal generation has ambiguous canonical-hash provenance",
            ));
        }
        for (rule_version_id, evaluation_id) in version_ids.into_iter().zip(evaluation_ids.iter().copied()) {
            let provenance_canonical = canonical_json(&json!({
                "action_family": proposal_item.action_family,
                "ingestion_item_id": proposal_item.ingestion_item_id,
                "intended_diff": intended_diff,
                "payload_version_id": proposal_item.payload_version_id,
                "proposal_id": proposal_id,
                "proposal_item_id": proposal_item.id,
                "rule_evaluation_id": evaluation_id,
                "rule_version_id": rule_version_id,
                "schema_version": "books.rule_proposal_item.provenance.v1",
            }))?;
            let provenance_hash = domain_hash(PROVENANCE_HASH_DOMAIN, &provenance_canonical);
            let id = str::uuid();
            let payload_version_id = proposal_item.payload_version_id;
            let ingestion_item_id = proposal_item.ingestion_item_id;
            let action_family = proposal_item.action_family.as_str();
            let actor_type = actor.actor_type.as_str();
            let actor_user_id = actor.user_id;
            let correlation_id = actor.correlation_id;
            db::query!(
                "INSERT INTO rule_proposal_items (
                     id, workspace_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
                     payload_version_id, ingestion_item_id, action_family, intended_diff_json,
                     canonical_provenance_sha256, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {evaluation_id}, {rule_version_id}, {proposal_id}, {proposal_item.id},
                     {payload_version_id}, {ingestion_item_id}, {action_family}, {intended_diff},
                     {provenance_hash}, {actor_type}, {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
        }
    }
    Ok(())
}

pub(crate) fn generation_create_key_fingerprint(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("rulegen:create:")?;
    let (fingerprint, item_id) = rest.split_once(':')?;
    if fingerprint.len() == 64
        && fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
        && Uuid::from_str(item_id).is_ok()
    {
        Some(fingerprint)
    } else {
        None
    }
}

fn derivation_key(fingerprint: &str, item_id: Uuid, operation: &str) -> String {
    format!("rulegen:{operation}:{fingerprint}:{item_id}")
}

fn sorted_ids(ids: &[Uuid]) -> Vec<Uuid> {
    let mut ids = ids.to_vec();
    ids.sort();
    ids
}

fn parse_origin(raw: &str) -> laravel::Result<RuleOrigin> {
    RuleOrigin::parse(raw).map_err(|err| laravel::Error::msg(err.to_string()))
}

fn domain_hash(domain: &str, canonical: &str) -> String {
    let mut bytes = Vec::with_capacity(domain.len() + canonical.len());
    bytes.extend_from_slice(domain.as_bytes());
    bytes.extend_from_slice(canonical.as_bytes());
    hex::encode(Sha256::digest(bytes))
}
