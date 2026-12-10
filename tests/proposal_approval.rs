use laravel::testing::prelude::*;

use std::str::FromStr;

use app::accounting::{CoaPreset, apply_coa_preset};
use app::ingestion::{
    EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDirection, NewEnvelope, NewItem,
    ReviewState, SourceChannel,
};
use app::jobs::{ApplyProposalJob, sweep_stale_apply_proposals};
use app::models::WorkspaceRole;
use app::proposals::{
    ApprovalRequestInput, NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalOperationOutcome,
    ProposalService, ReviewRoute, SubmitProposalInput,
};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::json;

async fn setup_workspace(slug: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Approval Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");
    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Approval Test Co', {slug}, 'PHP', 'Asia/Manila', {user_id})"
    )
    .insert()
    .await?;
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {user_id}, 'owner')"
    )
    .insert()
    .await?;
    apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    Ok((ws_id, user_id))
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

async fn expense_account_id(workspace_id: Uuid) -> laravel::Result<Uuid> {
    db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_type = 'expense' LIMIT 1")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing expense account"))
}

async fn create_item(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<(Uuid, Uuid)> {
    let source_key = format!("manual://approval-{key}");
    let idempotency_key = format!("approval-envelope-{key}");
    let payload_hash = format!("{:064x}", key.len() + 10);
    let envelope = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(
            NewEnvelope::manual(
                workspace_id,
                SourceChannel::ManualCsv,
                IngestionTargetKind::LedgerTransactionCandidate,
                source_key,
                idempotency_key,
                payload_hash,
                Some(user_id),
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let envelope_id = envelope.id;
    let item = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(
            NewItem {
                workspace_id,
                envelope_id,
                row_index: 0,
                external_line_id: Some(key.into()),
                transaction_date: Date::from_str("2026-11-03").unwrap(),
                description: "HILLTOP FUEL".into(),
                description_normalized: "hilltop fuel".into(),
                reference: Some("REF-1".into()),
                reference_normalized: Some("ref1".into()),
                strong_reference: Some(format!("approval-bank-{key}")),
                amount: Decimal::from_str("-54.20000000").unwrap(),
                currency_code: "PHP".into(),
                direction: ItemDirection::Outflow,
                payee_name: Some("Hilltop".into()),
                payee_normalized: Some("hilltop".into()),
                confidence: None,
                extraction_id: None,
                page: None,
                bbox: None,
                duplicate_metadata: json!({}),
                raw_payload: None,
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    Ok((envelope.id, item.id))
}

async fn party_id(workspace_id: Uuid, name: &str) -> laravel::Result<Uuid> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type)
         VALUES ({id}, {workspace_id}, {name}, 'vendor')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn create_bulk_items(workspace_id: Uuid, user_id: i64, key: &str, count: usize) -> laravel::Result<Vec<Uuid>> {
    let source_key = format!("manual://bulk-{key}");
    let idempotency_key = format!("bulk-envelope-{key}");
    let payload_hash = format!("{:064x}", key.len() + 1000);
    let envelope = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(
            NewEnvelope::manual(
                workspace_id,
                SourceChannel::ManualCsv,
                IngestionTargetKind::LedgerTransactionCandidate,
                source_key,
                idempotency_key,
                payload_hash,
                Some(user_id),
            ),
            actor(user_id),
        )
        .await
    })
    .await?;
    let envelope_id = envelope.id;
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let mut ids = Vec::new();
        for index in 0..count {
            let id = str::uuid();
            let external_line_id = format!("{key}-{index}");
            let description = format!("BULK FUEL {index}");
            let description_normalized = format!("bulk fuel {index}");
            let strong_reference = format!("bulk-ref-{key}-{index}");
            let amount = Decimal::from_str("-1.00000000").unwrap();
            let transaction_date = Date::from_str("2026-11-03").unwrap();
            let dedupe_hash = format!("{:064x}", index + 5000);
            let correlation_id = str::uuid();
            db::query!(
                "INSERT INTO ingestion_items (
                     id, workspace_id, envelope_id, row_index, external_line_id, transaction_date,
                     description, description_normalized, reference, reference_normalized, strong_reference,
                     amount, currency_code, direction, payee_name, payee_normalized, dedupe_hash,
                     created_by, correlation_id
                 ) VALUES (
                     {id}, {workspace_id}, {envelope_id}, {index}, {external_line_id}, {transaction_date},
                     {description}, {description_normalized}, NULL, NULL, {strong_reference},
                     {amount}, 'PHP', 'outflow', 'Bulk', 'bulk', {dedupe_hash},
                     {user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
            ids.push(id);
        }
        Ok(ids)
    })
    .await
}

fn category_effect(item_id: Uuid, account_id: Uuid) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AssignCategory,
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: Vec::new(),
        review_route: None,
    }
}

fn party_effect(item_id: Uuid, party_id: Uuid) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AssignParty,
        target_account_id: None,
        target_party_id: Some(party_id),
        tags: Vec::new(),
        review_route: None,
    }
}

fn tag_set_effect(item_id: Uuid, tags: &[&str]) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AddTag,
        target_account_id: None,
        target_party_id: None,
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        review_route: None,
    }
}

fn review_effect(item_id: Uuid, route: ReviewRoute) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::RouteReview,
        target_account_id: None,
        target_party_id: None,
        tags: Vec::new(),
        review_route: Some(route),
    }
}

fn proposal_input(workspace_id: Uuid, key: &str, effects: Vec<ProposalEffectInput>) -> NewProposalInput {
    NewProposalInput {
        workspace_id,
        proposal_type: "staged_row_effects".into(),
        idempotency_key: key.into(),
        effects,
        agent_provenance: None,
        rule_version_id: None,
        simulation_id: None,
    }
}

async fn create_submitted(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    effects: Vec<ProposalEffectInput>,
) -> laravel::Result<(ProposalOperationOutcome, ProposalOperationOutcome)> {
    let created = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(
            proposal_input(workspace_id, &format!("{key}-create"), effects),
            actor(user_id),
        )
        .await
    })
    .await?;
    let submit = SubmitProposalInput {
        workspace_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: created.payload_sha256.clone(),
        expected_base_state_sha256: created.base_state_sha256.clone(),
        idempotency_key: format!("{key}-submit"),
    };
    let submitted = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit, actor(user_id)).await
    })
    .await?;
    Ok((created, submitted))
}

#[derive(db::FromRow)]
struct ProposalItemRow {
    id: Uuid,
    ingestion_item_id: Uuid,
    action_family: String,
}

async fn proposal_items(workspace_id: Uuid, proposal_id: Uuid) -> laravel::Result<Vec<ProposalItemRow>> {
    db::query!(
        "SELECT id, ingestion_item_id, action_family FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id}
         ORDER BY ingestion_item_id, action_family"
    )
    .select_as()
    .await
}

fn approval_input(
    workspace_id: Uuid,
    submitted: &ProposalOperationOutcome,
    selected: Vec<Uuid>,
    key: &str,
) -> ApprovalRequestInput {
    ApprovalRequestInput {
        workspace_id,
        proposal_id: submitted.proposal_id,
        payload_version_id: submitted.payload_version_id,
        payload_sha256: submitted.payload_sha256.clone(),
        base_state_sha256: submitted.base_state_sha256.clone(),
        nonce: submitted.nonce.expect("submitted nonce"),
        selected_proposal_item_ids: selected,
        idempotency_key: key.into(),
    }
}

#[laravel::test]
async fn synchronous_selected_subset_applies_exact_outcomes_and_replays(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-sync").await?;
    let (_, first_item) = create_item(ws_id, user_id, "sync-first").await?;
    let (_, second_item) = create_item(ws_id, user_id, "sync-second").await?;
    let account_id = expense_account_id(ws_id).await?;
    let (_created, submitted) = create_submitted(
        ws_id,
        user_id,
        "sync",
        vec![
            category_effect(first_item, account_id),
            tag_set_effect(first_item, &["zulu", "Alpha", "alpha"]),
            category_effect(second_item, account_id),
        ],
    )
    .await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|row| row.action_family == "add_tag"));
    let mut selected = rows
        .iter()
        .filter(|row| row.ingestion_item_id == first_item)
        .map(|row| row.id)
        .collect::<Vec<_>>();
    selected.reverse();
    assert_eq!(selected.len(), 2);

    let input = approval_input(ws_id, &submitted, selected, "sync-approve");
    let input_for_call = input.clone();
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input_for_call, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.mode, "synchronous");
    assert_eq!(outcome.status, "partially_applied");
    assert_eq!(outcome.selected_count, 2);
    assert_eq!(outcome.applied_count, 2);
    assert_eq!(outcome.not_selected_count, 1);

    #[derive(db::FromRow)]
    struct AssignmentRow {
        assigned_account_id: Option<Uuid>,
        tags: serde_json::Value,
    }
    let assignment: AssignmentRow = db::query!(
        "SELECT assigned_account_id, tags FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {first_item}"
    )
    .select_one_as()
    .await?
    .expect("first item assignment");
    assert_eq!(assignment.assigned_account_id, Some(account_id));
    assert_eq!(assignment.tags, json!(["alpha", "zulu"]));
    let second_assignment_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {second_item}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(second_assignment_count, 0);

    let outcome_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(outcome_rows, 3);
    let not_selected: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'not_selected' AND outcome_reason = 'not_selected'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(not_selected, 1);
    let application_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(application_rows, 2);
    let open_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id} AND open_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_rows, 0);
    let journal_rows: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(journal_rows, 0, "approval must never write journals");

    let replay_input = input.clone();
    let replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, replay_input, actor(user_id)).await
    })
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.status, outcome.status);
    assert_eq!(replay.apply_token, outcome.apply_token);
    assert_eq!(replay.applied_count, outcome.applied_count);

    let mut conflict_input = input.clone();
    conflict_input.selected_proposal_item_ids.pop();
    let conflict = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, conflict_input, actor(user_id)).await
    })
    .await;
    assert!(conflict.is_err());
    assert!(
        conflict
            .unwrap_err()
            .to_string()
            .contains("proposal_idempotency_conflict")
    );

    let mut new_key_input = input.clone();
    new_key_input.idempotency_key = "sync-approve-new-key".into();
    let nonce_consumed = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, new_key_input, actor(user_id)).await
    })
    .await;
    assert!(nonce_consumed.is_err());
    assert!(
        nonce_consumed
            .unwrap_err()
            .to_string()
            .contains("proposal_invalid_status")
    );
    Ok(())
}

#[laravel::test]
async fn async_approval_chunks_resumes_idempotently_and_enforces_single_claim(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-async").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "async", 101).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    let queue = queue::fake();
    let (_created, submitted) = create_submitted(ws_id, user_id, "async", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    assert_eq!(rows.len(), 101);
    let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let input = approval_input(ws_id, &submitted, selected, "async-approve");
    let input_for_call = input.clone();
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input_for_call, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.mode, "asynchronous");
    assert_eq!(outcome.status, "applying");
    assert_eq!(outcome.selected_count, 101);
    queue.assert_pushed::<ApplyProposalJob>();
    let apply_token = outcome.apply_token.expect("async apply token");

    let worker_id = str::uuid();
    let first_chunk = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::apply_next_chunk(ws_id, submitted.proposal_id, apply_token, worker_id, 1).await
    })
    .await?;
    assert!(first_chunk.claimed);
    assert!(!first_chunk.complete);
    assert_eq!(first_chunk.processed_count, 100);
    let first_chunk_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(first_chunk_rows, 100);

    let competing_worker = str::uuid();
    let competing = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::apply_next_chunk(ws_id, submitted.proposal_id, apply_token, competing_worker, 1).await
    })
    .await?;
    assert!(!competing.claimed, "active lease must reject a competing worker");

    ApplyProposalJob {
        workspace_id: ws_id,
        proposal_id: submitted.proposal_id,
        apply_token,
        attempt: 1,
        worker_id,
    }
    .handle()
    .await?;

    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(status, "applied");
    let application_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        application_rows, 101,
        "resume must not duplicate committed chunk outcomes"
    );
    let distinct_items: i64 = db::query!(
        "SELECT COUNT(DISTINCT proposal_item_id) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(distinct_items, 101);
    let chunk_indexes: Vec<serde_json::Value> = db::query!(
        "SELECT jsonb_agg(DISTINCT chunk_index) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .map_or_else(Vec::new, |value: serde_json::Value| {
        value.as_array().cloned().unwrap_or_default()
    });
    assert_eq!(chunk_indexes.len(), 2);
    let open_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id} AND open_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_rows, 0);
    let heartbeat_cleared: bool = db::query!(
        "SELECT apply_heartbeat_at IS NULL FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    assert!(heartbeat_cleared, "terminal application clears the lease heartbeat");
    let journal_rows: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(journal_rows, 0);
    Ok(())
}

#[laravel::test]
async fn additive_tags_review_routing_and_exact_effects_are_idempotent(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-idempotent-effects").await?;
    let (_, item_id) = create_item(ws_id, user_id, "idempotent").await?;
    let account_id = expense_account_id(ws_id).await?;
    let assignment_id = str::uuid();
    let existing_tags = json!(["alpha"]);
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (
                 id, workspace_id, item_id, assigned_account_id, tags
             ) VALUES ({assignment_id}, {ws_id}, {item_id}, {account_id}, {existing_tags})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    let (_created, submitted) = create_submitted(
        ws_id,
        user_id,
        "idempotent",
        vec![
            category_effect(item_id, account_id),
            tag_set_effect(item_id, &["alpha", "zulu"]),
            review_effect(item_id, ReviewRoute::Ready),
        ],
    )
    .await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let input = approval_input(ws_id, &submitted, selected, "idempotent-approve");
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.status, "applied");
    assert_eq!(outcome.applied_count, 2);
    assert_eq!(outcome.skipped_already_applied_count, 1);

    #[derive(db::FromRow)]
    struct StateRow {
        assigned_account_id: Option<Uuid>,
        tags: serde_json::Value,
        assignment_version: i32,
    }
    let assignment: StateRow = db::query!(
        "SELECT assigned_account_id, tags, assignment_version
         FROM ingestion_item_staging_assignments WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .select_one_as()
    .await?
    .expect("assignment");
    assert_eq!(assignment.assigned_account_id, Some(account_id));
    assert_eq!(assignment.tags, json!(["alpha", "zulu"]));
    assert_eq!(assignment.assignment_version, 2);
    let review_state: String =
        db::query!("SELECT review_state FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id}")
            .scalar()
            .await?
            .expect("review state");
    assert_eq!(review_state, "ready");
    let review_events: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND item_id = {item_id} AND event_type = 'item.review_state_changed'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(review_events, 1);
    Ok(())
}

#[laravel::test]
async fn validation_failures_are_explicit_per_row_without_hidden_partial_effects(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-validation").await?;
    let (_, category_item) = create_item(ws_id, user_id, "validation-category").await?;
    let (_, party_item) = create_item(ws_id, user_id, "validation-party").await?;
    let (_, review_item) = create_item(ws_id, user_id, "validation-review").await?;
    let (commit_envelope, commit_item) = create_item(ws_id, user_id, "validation-commit").await?;
    let account_id = expense_account_id(ws_id).await?;
    let party_id = party_id(ws_id, "Inactive Vendor").await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE accounts SET is_active = FALSE, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {account_id}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE parties SET is_active = FALSE, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {party_id}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE ingestion_items SET review_state = 'rejected', updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {review_item}"
        )
        .update()
        .await?;
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            commit_envelope,
            EnvelopeIngestionState::Normalizing,
            actor(user_id),
            None,
        )
        .await?;
        IngestionService::transition_envelope_ingestion_state(
            ws_id,
            commit_envelope,
            EnvelopeIngestionState::Normalized,
            actor(user_id),
            None,
        )
        .await?;
        db::query!(
            "UPDATE ingestion_items SET commit_state = 'ready_to_commit', updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {commit_item}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE ingestion_items SET commit_state = 'commit_in_progress', updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {commit_item}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;

    let (_created, submitted) = create_submitted(
        ws_id,
        user_id,
        "validation",
        vec![
            category_effect(category_item, account_id),
            party_effect(party_item, party_id),
            review_effect(review_item, ReviewRoute::Ready),
            category_effect(commit_item, account_id),
        ],
    )
    .await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let input = approval_input(ws_id, &submitted, selected, "validation-approve");
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.status, "partially_applied");
    assert_eq!(outcome.validation_failed_count, 4);
    assert_eq!(outcome.applied_count, 0);

    let reasons: Vec<String> = db::query!(
        "SELECT outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
         ORDER BY ingestion_item_id, action_family"
    )
    .select_as()
    .await?;
    assert!(reasons.contains(&"target_account_inactive".to_owned()));
    assert!(reasons.contains(&"target_party_inactive".to_owned()));
    assert!(reasons.contains(&"invalid_review_transition".to_owned()));
    assert!(reasons.contains(&"commit_already_started".to_owned()));
    let assignments: i64 =
        db::query!("SELECT COUNT(*) FROM ingestion_item_staging_assignments WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(assignments, 0);
    Ok(())
}

#[laravel::test]
async fn approval_fences_nonce_payload_version_expiry_cancellation_stale_state_and_role(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-fencing").await?;
    let (_, item_id) = create_item(ws_id, user_id, "fencing").await?;
    let account_id = expense_account_id(ws_id).await?;
    let (_created, submitted) =
        create_submitted(ws_id, user_id, "fencing", vec![category_effect(item_id, account_id)]).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();

    let mut bad_nonce = approval_input(ws_id, &submitted, selected.clone(), "fencing-approve");
    bad_nonce.nonce = str::uuid();
    let nonce_error = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, bad_nonce, actor(user_id)).await
    })
    .await;
    assert!(nonce_error.unwrap_err().to_string().contains("proposal_nonce_mismatch"));

    let mut bad_version = approval_input(ws_id, &submitted, selected.clone(), "fencing-approve");
    bad_version.payload_version_id = str::uuid();
    let version_error = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, bad_version, actor(user_id)).await
    })
    .await;
    assert!(version_error.unwrap_err().to_string().contains("payload version"));

    db::query!(
        "UPDATE proposals SET expires_at = now() - INTERVAL '1 minute'
         WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .update()
    .await?;
    let expired_input = approval_input(ws_id, &submitted, selected.clone(), "fencing-approve");
    let expired_error = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, expired_input, actor(user_id)).await
    })
    .await;
    assert!(expired_error.unwrap_err().to_string().contains("proposal_expired"));

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(
            ws_id,
            submitted.proposal_id,
            actor(user_id),
            Some("test cancel".into()),
        )
        .await
    })
    .await?;
    let cancelled_input = approval_input(ws_id, &submitted, selected, "fencing-approve");
    let cancelled_error = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, cancelled_input, actor(user_id)).await
    })
    .await;
    assert!(
        cancelled_error
            .unwrap_err()
            .to_string()
            .contains("proposal_invalid_status")
    );

    let (_, stale_item) = create_item(ws_id, user_id, "stale").await?;
    let (_stale_created, stale_submitted) =
        create_submitted(ws_id, user_id, "stale", vec![category_effect(stale_item, account_id)]).await?;
    let assignment_id = str::uuid();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, assigned_account_id)
             VALUES ({assignment_id}, {ws_id}, {stale_item}, {account_id})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;
    let stale_rows = proposal_items(ws_id, stale_submitted.proposal_id).await?;
    let stale_input = approval_input(
        ws_id,
        &stale_submitted,
        stale_rows.iter().map(|row| row.id).collect(),
        "stale-approve",
    );
    let stale_error = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, stale_input, actor(user_id)).await
    })
    .await;
    assert!(
        stale_error
            .unwrap_err()
            .to_string()
            .contains("proposal_stale_base_state")
    );

    let (_, role_item) = create_item(ws_id, user_id, "role").await?;
    let (_role_created, role_submitted) =
        create_submitted(ws_id, user_id, "role", vec![category_effect(role_item, account_id)]).await?;
    let role_user: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Role Tester', 'role-tester@example.com', 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("role user id");
    let role_member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({role_member_id}, {ws_id}, {role_user}, 'accountant')"
    )
    .insert()
    .await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE workspace_members SET role = 'viewer', updated_at = now()
             WHERE workspace_id = {ws_id} AND user_id = {role_user}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    let role_rows = proposal_items(ws_id, role_submitted.proposal_id).await?;
    let role_input = approval_input(
        ws_id,
        &role_submitted,
        role_rows.iter().map(|row| row.id).collect(),
        "role-approve",
    );
    let role_error = with_workspace_context(ws_id, Some(role_user), WorkspaceRole::Viewer, async move |_ctx| {
        ProposalService::approve(ws_id, role_input, actor(role_user)).await
    })
    .await;
    assert!(
        role_error
            .unwrap_err()
            .to_string()
            .contains("proposal_approval_forbidden")
    );
    Ok(())
}

#[laravel::test]
async fn concurrent_duplicate_approval_replays_exactly_one_application(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-concurrent").await?;
    let (_, item_id) = create_item(ws_id, user_id, "concurrent").await?;
    let account_id = expense_account_id(ws_id).await?;
    let (_created, submitted) =
        create_submitted(ws_id, user_id, "concurrent", vec![category_effect(item_id, account_id)]).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "concurrent-approve",
    );
    let first_input = input.clone();
    let second_input = input.clone();
    let first_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, first_input, actor(user_id)).await
    });
    let second_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, second_input, actor(user_id)).await
    });
    let (first, second) = tokio::join!(first_future, second_future);
    let first = first?;
    let second = second?;
    assert_ne!(first.idempotent_replay, second.idempotent_replay);
    assert_eq!(first.apply_token, second.apply_token);
    let applications: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(applications, 1);
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 1);

    let (_, second_item_id) = create_item(ws_id, user_id, "concurrent-distinct").await?;
    let (_second_created, second_submitted) = create_submitted(
        ws_id,
        user_id,
        "concurrent-distinct",
        vec![category_effect(second_item_id, account_id)],
    )
    .await?;
    let second_rows = proposal_items(ws_id, second_submitted.proposal_id).await?;
    let selected = second_rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let distinct_a = approval_input(ws_id, &second_submitted, selected.clone(), "concurrent-distinct-a");
    let distinct_b = approval_input(ws_id, &second_submitted, selected, "concurrent-distinct-b");
    let distinct_a_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, distinct_a, actor(user_id)).await
    });
    let distinct_b_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, distinct_b, actor(user_id)).await
    });
    let (distinct_a_result, distinct_b_result) = tokio::join!(distinct_a_future, distinct_b_future);
    assert_ne!(
        distinct_a_result.is_ok(),
        distinct_b_result.is_ok(),
        "exactly one distinct concurrent approval may win"
    );
    let losing = if distinct_a_result.is_ok() {
        distinct_b_result
    } else {
        distinct_a_result
    };
    assert!(losing.unwrap_err().to_string().contains("proposal_invalid_status"));
    let second_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {second_submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(second_applications, 1);
    Ok(())
}

#[laravel::test]
async fn cross_workspace_approval_and_application_reads_are_denied(_app: Application) -> laravel::Result<()> {
    let (ws_a, user_a) = setup_workspace("approval-rls-a").await?;
    let (ws_b, user_b) = setup_workspace("approval-rls-b").await?;
    let (_, item_id) = create_item(ws_a, user_a, "rls").await?;
    let account_id = expense_account_id(ws_a).await?;
    let (_created, submitted) =
        create_submitted(ws_a, user_a, "rls", vec![category_effect(item_id, account_id)]).await?;
    let rows = proposal_items(ws_a, submitted.proposal_id).await?;
    let input = approval_input(ws_a, &submitted, rows.iter().map(|row| row.id).collect(), "rls-approve");

    let cross_input = input.clone();
    let cross = with_workspace_context(ws_b, Some(user_b), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_b, cross_input, actor(user_b)).await
    })
    .await;
    assert!(cross.is_err());
    assert!(cross.unwrap_err().to_string().contains("proposal_workspace_mismatch"));

    let valid_input = input.clone();
    let outcome = with_workspace_context(ws_a, Some(user_a), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_a, valid_input, actor(user_a)).await
    })
    .await?;
    assert_eq!(outcome.status, "applied");
    let visible_in_b = with_workspace_context(ws_b, Some(user_b), WorkspaceRole::Owner, async move |_ctx| {
        let count: i64 = db::query!(
            "SELECT COUNT(*) FROM proposal_effect_applications
             WHERE workspace_id = {ws_a} AND proposal_id = {submitted.proposal_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        Ok::<i64, laravel::Error>(count)
    })
    .await?;
    assert_eq!(visible_in_b, 0);
    Ok(())
}

#[laravel::test]
async fn async_chunk_marks_changed_rows_stale_and_preserves_partial_outcomes(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-async-stale").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "async-stale", 101).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    let _queue = queue::fake();
    let (_created, submitted) = create_submitted(ws_id, user_id, "async-stale", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "async-stale-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    let apply_token = outcome.apply_token.expect("apply token");

    let stale_item = item_ids[0];
    let assignment_id = str::uuid();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, assigned_account_id)
             VALUES ({assignment_id}, {ws_id}, {stale_item}, {account_id})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await?;

    ApplyProposalJob {
        workspace_id: ws_id,
        proposal_id: submitted.proposal_id,
        apply_token,
        attempt: 1,
        worker_id: str::uuid(),
    }
    .handle()
    .await?;

    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("status");
    assert_eq!(status, "partially_applied");
    let stale_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'stale' AND outcome_reason = 'base_state_changed'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(stale_count, 1);
    let applied_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(applied_count, 100);
    Ok(())
}

#[laravel::test]
async fn sync_boundary_100_is_synchronous(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-sync-100").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "sync100", 100).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    let (_created, submitted) = create_submitted(ws_id, user_id, "sync100", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "sync100-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.mode, "synchronous");
    assert_eq!(outcome.status, "applied");
    assert_eq!(outcome.selected_count, 100);
    assert_eq!(outcome.applied_count, 100);
    Ok(())
}

#[laravel::test]
async fn role_revocation_marks_remaining_chunks_validation_failed(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-sweeper").await?;
    let approver_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Approver', 'approver@example.com', 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("approver id");
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {approver_id}, 'accountant')"
    )
    .insert()
    .await?;
    let item_ids = create_bulk_items(ws_id, user_id, "sweeper", 101).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    let queue = queue::fake();
    let (_created, submitted) = create_submitted(ws_id, user_id, "sweeper", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "sweeper-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(approver_id), WorkspaceRole::Accountant, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(approver_id)).await
    })
    .await?;
    assert_eq!(outcome.status, "applying");
    queue.assert_pushed::<ApplyProposalJob>();
    let apply_token = outcome.apply_token.expect("apply token");

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE workspace_members SET role = 'viewer', updated_at = now()
             WHERE workspace_id = {ws_id} AND user_id = {approver_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    ApplyProposalJob {
        workspace_id: ws_id,
        proposal_id: submitted.proposal_id,
        apply_token,
        attempt: 1,
        worker_id: str::uuid(),
    }
    .handle()
    .await?;
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("status");
    assert_eq!(status, "partially_applied");
    let validation_failures: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'validation_failed' AND outcome_reason = 'approval_capability_revoked'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(validation_failures, 101);
    let failure_records: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'validation_failed' AND outcome_reason = 'approval_capability_revoked'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(failure_records, 101);
    Ok(())
}

#[laravel::test]
async fn stale_apply_crash_requeues_same_token_and_exhausts_after_three_attempts(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-crash-sweeper").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "crash", 101).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    for item_id in &item_ids {
        let item_id = *item_id;
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            IngestionService::transition_review_state(ws_id, item_id, ReviewState::Ready, actor(user_id), None).await
        })
        .await?;
    }
    let queue = queue::fake();
    let (_created, submitted) = create_submitted(ws_id, user_id, "crash", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "crash-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.status, "applying");
    let apply_token = outcome.apply_token.expect("apply token");

    for expected_attempt in 2..=3 {
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE proposals SET apply_lease_expires_at = now() - INTERVAL '1 second', updated_at = now()
                 WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await?;
        assert_eq!(sweep_stale_apply_proposals().await?, 1);
        let attempts: i32 = db::query!(
            "SELECT apply_attempts FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
        )
        .scalar()
        .await?
        .expect("attempts");
        assert_eq!(attempts, expected_attempt);
        let token: Option<laravel::str::Uuid> = db::query!(
            "SELECT apply_token FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
        )
        .scalar()
        .await?;
        assert_eq!(token, Some(apply_token));
    }

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposals SET apply_lease_expires_at = now() - INTERVAL '1 second', updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    assert_eq!(sweep_stale_apply_proposals().await?, 1);
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("status");
    assert_eq!(status, "failed");
    let failed_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'failed_internal'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(failed_count, 101);
    let failure_records: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'failed_internal'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(failure_records, 101);
    let needs_review_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_items
         WHERE workspace_id = {ws_id} AND review_state = 'needs_review'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        needs_review_count, 101,
        "terminal asynchronous application failure must recompute open rows back to attention"
    );
    queue.assert_pushed::<ApplyProposalJob>();
    Ok(())
}

#[laravel::test]
async fn terminal_application_releases_overlap_and_application_records_are_immutable(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-overlap-release").await?;
    let (_, item_id) = create_item(ws_id, user_id, "overlap-release").await?;
    let account_id = expense_account_id(ws_id).await?;
    let (_created, submitted) = create_submitted(
        ws_id,
        user_id,
        "overlap-first",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "overlap-first-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.status, "applied");

    let (_second_created, second_submitted) = create_submitted(
        ws_id,
        user_id,
        "overlap-second",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    assert_eq!(second_submitted.status, "pending_review");
    let second_rows = proposal_items(ws_id, second_submitted.proposal_id).await?;
    let second_input = approval_input(
        ws_id,
        &second_submitted,
        second_rows.iter().map(|row| row.id).collect(),
        "overlap-second-approve",
    );
    let second_outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, second_input, actor(user_id)).await
    })
    .await?;
    assert_eq!(second_outcome.status, "applied");
    assert_eq!(second_outcome.skipped_already_applied_count, 1);

    let application_id: Uuid = db::query!(
        "SELECT id FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id} LIMIT 1"
    )
    .scalar()
    .await?
    .expect("application row");
    let update = db::query!(
        "UPDATE proposal_effect_applications SET outcome_reason = 'mutated'
         WHERE workspace_id = {ws_id} AND id = {application_id}"
    )
    .update()
    .await;
    assert!(update.is_err());
    assert!(
        update
            .unwrap_err()
            .to_string()
            .contains("proposal effect application records are immutable")
    );
    let delete = db::query!(
        "DELETE FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND id = {application_id}"
    )
    .update()
    .await;
    assert!(delete.is_err());
    assert!(
        delete
            .unwrap_err()
            .to_string()
            .contains("proposal effect application records are immutable")
    );
    Ok(())
}

#[laravel::test]
async fn approval_input_enforces_selection_shape_and_async_maximum(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-input-limits").await?;
    let base = ApprovalRequestInput {
        workspace_id: ws_id,
        proposal_id: str::uuid(),
        payload_version_id: str::uuid(),
        payload_sha256: "0".repeat(64),
        base_state_sha256: "1".repeat(64),
        nonce: str::uuid(),
        selected_proposal_item_ids: Vec::new(),
        idempotency_key: "limits-approve".into(),
    };
    let empty = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, {
        let input = base.clone();
        async move |_ctx| ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await;
    assert!(empty.unwrap_err().to_string().contains("at least one selected"));

    let duplicate_id = str::uuid();
    let duplicate = ApprovalRequestInput {
        selected_proposal_item_ids: vec![duplicate_id, duplicate_id],
        ..base.clone()
    };
    let duplicate = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, duplicate, actor(user_id)).await
    })
    .await;
    assert!(duplicate.unwrap_err().to_string().contains("must be unique"));

    let too_many = ApprovalRequestInput {
        selected_proposal_item_ids: (0..1_001).map(|_| str::uuid()).collect(),
        ..base
    };
    let too_many = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, too_many, actor(user_id)).await
    })
    .await;
    assert!(
        too_many
            .unwrap_err()
            .to_string()
            .contains("maximum 1000 selected items")
    );
    Ok(())
}

async fn custom_account_id(workspace_id: Uuid, key: &str) -> laravel::Result<Uuid> {
    let id = str::uuid();
    let account_number = format!("9{:05}", key.len() + 1000);
    db::query!(
        "INSERT INTO accounts (id, workspace_id, account_number, name, account_type, normal_balance, currency_code)
         VALUES ({id}, {workspace_id}, {account_number}, {key}, 'expense', 'debit', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn financial_account_id(workspace_id: Uuid) -> laravel::Result<Uuid> {
    let cash_id: Uuid =
        db::query!("SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_number = '10100'")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing cash account"))?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {cash_id}, 'Operating Bank', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

#[laravel::test]
async fn async_deleted_target_entities_are_explicit_stale_rows_not_internal_failure(
    _app: Application,
) -> laravel::Result<()> {
    for family in ["account", "party"] {
        let slug = format!("approval-missing-{family}");
        let (ws_id, user_id) = setup_workspace(&slug).await?;
        let item_ids = create_bulk_items(ws_id, user_id, &format!("missing-{family}"), 101).await?;
        let account_id = custom_account_id(ws_id, &format!("missing account {family}")).await?;
        let party_id = party_id(ws_id, &format!("missing party {family}")).await?;
        let effects = item_ids
            .iter()
            .map(|item_id| {
                if family == "account" {
                    category_effect(*item_id, account_id)
                } else {
                    party_effect(*item_id, party_id)
                }
            })
            .collect::<Vec<_>>();
        let queue = queue::fake();
        let (_created, submitted) = create_submitted(ws_id, user_id, &format!("missing-{family}"), effects).await?;
        let rows = proposal_items(ws_id, submitted.proposal_id).await?;
        let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();
        let input = approval_input(ws_id, &submitted, selected, &format!("missing-{family}-approve"));
        let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            ProposalService::approve(ws_id, input, actor(user_id)).await
        })
        .await?;
        assert_eq!(outcome.mode, "asynchronous");
        queue.assert_pushed::<ApplyProposalJob>();
        let apply_token = outcome.apply_token.expect("apply token");

        if family == "account" {
            db::query!("DELETE FROM accounts WHERE workspace_id = {ws_id} AND id = {account_id}")
                .update()
                .await?;
        } else {
            db::query!("DELETE FROM parties WHERE workspace_id = {ws_id} AND id = {party_id}")
                .update()
                .await?;
        }

        ApplyProposalJob {
            workspace_id: ws_id,
            proposal_id: submitted.proposal_id,
            apply_token,
            attempt: 1,
            worker_id: str::uuid(),
        }
        .handle()
        .await?;

        #[derive(Debug, db::FromRow)]
        struct OutcomeCount {
            outcome_status: String,
            outcome_reason: Option<String>,
            count: i64,
        }
        let outcomes: Vec<OutcomeCount> = db::query!(
            "SELECT outcome_status, outcome_reason, COUNT(*) AS count
             FROM proposal_effect_applications
             WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
             GROUP BY outcome_status, outcome_reason"
        )
        .select_as()
        .await?;
        let expected_reason = if family == "account" {
            "target_account_state_changed"
        } else {
            "target_party_state_changed"
        };
        assert_eq!(outcomes.len(), 1, "{family} outcomes: {outcomes:?}");
        assert_eq!(outcomes[0].outcome_status, "stale");
        assert_eq!(outcomes[0].outcome_reason.as_deref(), Some(expected_reason));
        assert_eq!(outcomes[0].count, 101);
        let status: String =
            db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
                .scalar()
                .await?
                .expect("proposal status");
        assert_eq!(status, "partially_applied");
        let assignments: i64 =
            db::query!("SELECT COUNT(*) FROM ingestion_item_staging_assignments WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
        assert_eq!(assignments, 0);
    }
    Ok(())
}

#[laravel::test]
async fn financial_account_correction_and_approval_share_canonical_item_lock_order(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-lock-order").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "lock-order", 12).await?;
    let first_item = item_ids[0];
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {first_item}")
            .scalar()
            .await?
            .expect("item envelope");
    let mut canonical_ids = item_ids.clone();
    canonical_ids.sort();
    for (index, item_id) in canonical_ids.iter().enumerate() {
        let temporary_row_index = (canonical_ids.len() + index + 1) as i32;
        db::query!(
            "UPDATE ingestion_items SET row_index = {temporary_row_index}
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .update()
        .await?;
    }
    for (index, item_id) in canonical_ids.iter().enumerate() {
        let inverted_row_index = (canonical_ids.len() - index) as i32;
        db::query!(
            "UPDATE ingestion_items SET row_index = {inverted_row_index}
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .update()
        .await?;
    }

    let category_id = custom_account_id(ws_id, "lock-order category").await?;
    let financial_account_id = financial_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, category_id))
        .collect::<Vec<_>>();
    let (_created, submitted) = create_submitted(ws_id, user_id, "lock-order", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let selected = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let input = approval_input(ws_id, &submitted, selected, "lock-order-approve");

    let approval_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    });
    let correction_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws_id, envelope_id, financial_account_id, actor(user_id)).await
    });
    let (approval_result, correction_result) = tokio::join!(approval_future, correction_future);

    if let Err(error) = &approval_result {
        let message = error.to_string();
        assert!(!message.contains("deadlock detected"), "approval deadlocked: {message}");
        assert!(
            message.contains("proposal_stale_base_state") || message.contains("proposal_stale_hash"),
            "approval may lose the race only through explicit stale-state fencing: {message}"
        );
    }
    if let Err(error) = &correction_result {
        let message = error.to_string();
        assert!(
            !message.contains("deadlock detected"),
            "financial-account correction deadlocked: {message}"
        );
        panic!("financial-account correction should complete or wait behind canonical locks: {message}");
    }
    Ok(())
}

#[laravel::test]
async fn sync_deleted_targets_recompute_as_stale_base_state_not_internal_error(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-sync-missing-targets").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "sync-missing", 2).await?;
    let account_id = custom_account_id(ws_id, "sync missing category").await?;
    let party_id = party_id(ws_id, "sync missing party").await?;
    let effects = vec![
        category_effect(item_ids[0], account_id),
        party_effect(item_ids[1], party_id),
    ];
    let (_created, submitted) = create_submitted(ws_id, user_id, "sync-missing", effects).await?;
    db::query!("DELETE FROM accounts WHERE workspace_id = {ws_id} AND id = {account_id}")
        .update()
        .await?;
    db::query!("DELETE FROM parties WHERE workspace_id = {ws_id} AND id = {party_id}")
        .update()
        .await?;

    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "sync-missing-approve",
    );
    let result = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await;
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("proposal_stale_base_state"),
        "unexpected error: {message}"
    );
    assert!(
        !message.contains("not found for proposal base state"),
        "unexpected error: {message}"
    );
    let applications: i64 =
        db::query!("SELECT COUNT(*) FROM proposal_effect_applications WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(applications, 0);
    Ok(())
}

#[laravel::test]
async fn stale_terminal_failure_revalidates_generation_and_refreshed_lease_after_lock(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("approval-sweeper-lease-race").await?;
    let item_ids = create_bulk_items(ws_id, user_id, "lease-race", 101).await?;
    let account_id = expense_account_id(ws_id).await?;
    let effects = item_ids
        .iter()
        .map(|item_id| category_effect(*item_id, account_id))
        .collect::<Vec<_>>();
    let queue = queue::fake();
    let (_created, submitted) = create_submitted(ws_id, user_id, "lease-race", effects).await?;
    let rows = proposal_items(ws_id, submitted.proposal_id).await?;
    let input = approval_input(
        ws_id,
        &submitted,
        rows.iter().map(|row| row.id).collect(),
        "lease-race-approve",
    );
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    let apply_token = outcome.apply_token.expect("apply token");
    assert_eq!(outcome.mode, "asynchronous");
    queue.assert_pushed::<ApplyProposalJob>();

    db::query!(
        "UPDATE proposals
         SET apply_attempts = 3, apply_lease_expires_at = now() - INTERVAL '1 second', updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .update()
    .await?;
    let scanned_attempts: i32 = db::query!(
        "SELECT apply_attempts FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .expect("scanned attempts");
    assert_eq!(scanned_attempts, 3);

    // This is the locked-invariant equivalent of the race: the sweeper scanned an expired
    // generation, then the healthy worker committed a chunk and refreshed its lease before
    // the sweeper acquired the proposal row lock. Failure must become a no-op.
    db::query!(
        "UPDATE proposals
         SET apply_heartbeat_at = now(), apply_lease_expires_at = now() + INTERVAL '120 seconds', updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .update()
    .await?;
    let failed = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::fail_stale_apply_attempt_generation(
            ws_id,
            submitted.proposal_id,
            apply_token,
            scanned_attempts,
            "apply_attempt_exhausted: maximum 3 attempts reached".into(),
        )
        .await
    })
    .await?;
    assert!(!failed);
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(status, "applying");
    let failed_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'failed_internal'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(failed_rows, 0);

    db::query!(
        "UPDATE proposals
         SET apply_lease_expires_at = now() - INTERVAL '1 second', updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}"
    )
    .update()
    .await?;
    let wrong_generation_failed = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::fail_stale_apply_attempt_generation(
            ws_id,
            submitted.proposal_id,
            apply_token,
            scanned_attempts - 1,
            "apply_attempt_exhausted: maximum 3 attempts reached".into(),
        )
        .await
    })
    .await?;
    assert!(!wrong_generation_failed);
    let failed = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::fail_stale_apply_attempt_generation(
            ws_id,
            submitted.proposal_id,
            apply_token,
            scanned_attempts,
            "apply_attempt_exhausted: maximum 3 attempts reached".into(),
        )
        .await
    })
    .await?;
    assert!(failed);
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {submitted.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(status, "failed");
    let failed_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
           AND outcome_status = 'failed_internal'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(failed_rows, 101);
    Ok(())
}
