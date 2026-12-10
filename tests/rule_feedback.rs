use app::business_rules::{
    BusinessRuleService, BusinessRuleStatus, EditBusinessRuleInput, NewBusinessRuleInput, NewRuleSimulationInput,
    TransitionBusinessRuleInput,
};
use app::ingestion::{
    CommitState, EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDirection,
    NewEnvelope, NewItem, ReviewState, SourceChannel,
};
use app::models::{User, WorkspaceRole};
use app::proposals::{
    ApprovalRequestInput, NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalService,
    ReviseProposalInput, SubmitProposalInput,
};
use app::rule_feedback::{ManualCorrectionInput, NotThisInput, RejectProposalInput, RuleFeedbackService};
use app::rule_proposals::{GenerateRuleProposalsInput, RuleProposalService};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use laravel::time::civil::Date;
use serde_json::{Value, json};
use std::str::FromStr;

async fn create_user(email: &str) -> User {
    let password = Password::from("RuleFeedback!2026");
    create!(User {
        name: "Rule Feedback Owner",
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn workspace(app: &Application, slug: &str) -> (Uuid, User) {
    let user = create_user(&format!("{slug}@example.com")).await;
    let response = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": slug,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    let workspace_id = response.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    (workspace_id, user)
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

async fn expense_account_id(workspace_id: Uuid) -> laravel::Result<Uuid> {
    db::query!(
        "SELECT id FROM accounts WHERE workspace_id = {workspace_id} AND account_type = 'expense' ORDER BY account_number LIMIT 1"
    )
    .scalar()
    .await?
    .ok_or_else(|| laravel::Error::msg("missing expense account"))
}

async fn custom_account_id(workspace_id: Uuid, number: &str, name: &str) -> laravel::Result<Uuid> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO accounts (id, workspace_id, account_number, name, account_type, normal_balance, currency_code)
         VALUES ({id}, {workspace_id}, {number}, {name}, 'expense', 'debit', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn create_item_with_description(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    description: &str,
    description_normalized: &str,
) -> laravel::Result<Uuid> {
    let source_key = format!("manual://{key}");
    let idempotency_key = format!("idem-{key}");
    let payload_hash = format!("{:064x}", key.len());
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
    let description = description.to_string();
    let description_normalized = description_normalized.to_string();
    let strong_reference = format!("bank-{key}");
    let external_line_id = key.to_string();
    let item = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(
            NewItem {
                workspace_id,
                envelope_id,
                row_index: 0,
                external_line_id: Some(external_line_id),
                transaction_date: Date::from_str("2026-11-03").unwrap(),
                description,
                description_normalized,
                reference: Some("REF-1".into()),
                reference_normalized: Some("ref1".into()),
                strong_reference: Some(strong_reference),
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
    Ok(item.id)
}

async fn create_item(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<Uuid> {
    create_item_with_description(workspace_id, user_id, key, "HILLTOP FUEL", "hilltop fuel").await
}

async fn create_reconciliation_item(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<Uuid> {
    let source_key = format!("manual://{key}");
    let idempotency_key = format!("idem-{key}");
    let payload_hash = format!("{:064x}", key.len());
    let envelope = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_envelope(
            NewEnvelope::manual(
                workspace_id,
                SourceChannel::ManualCsv,
                IngestionTargetKind::ReconciliationStatementCandidate,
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
    let item = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::create_item(
            NewItem {
                workspace_id,
                envelope_id: envelope.id,
                row_index: 0,
                external_line_id: Some(key.into()),
                transaction_date: Date::from_str("2026-11-03").unwrap(),
                description: "HILLTOP FUEL".into(),
                description_normalized: "hilltop fuel".into(),
                reference: None,
                reference_normalized: None,
                strong_reference: Some(format!("bank-{key}")),
                amount: Decimal::from_str("-54.20000000").unwrap(),
                currency_code: "PHP".into(),
                direction: ItemDirection::Outflow,
                payee_name: None,
                payee_normalized: None,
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
    Ok(item.id)
}

async fn transition_review_ready(workspace_id: Uuid, user_id: i64, item_id: Uuid) -> laravel::Result<()> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_review_state(
            workspace_id,
            item_id,
            ReviewState::Ready,
            actor(user_id),
            Some("test fixture marks row ready".into()),
        )
        .await
    })
    .await
}

async fn normalize_envelope_for_item(workspace_id: Uuid, user_id: i64, item_id: Uuid) -> laravel::Result<()> {
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item envelope missing"))?;
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_envelope_ingestion_state(
            workspace_id,
            envelope_id,
            EnvelopeIngestionState::Normalizing,
            actor(user_id),
            None,
        )
        .await?;
        IngestionService::transition_envelope_ingestion_state(
            workspace_id,
            envelope_id,
            EnvelopeIngestionState::Normalized,
            actor(user_id),
            None,
        )
        .await
    })
    .await
}

async fn transition_commit(
    workspace_id: Uuid,
    user_id: i64,
    item_id: Uuid,
    state: CommitState,
    key: &str,
) -> laravel::Result<()> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_commit_state(workspace_id, item_id, state, actor(user_id), Some(key.into())).await
    })
    .await?;
    Ok(())
}

async fn manual_correct(
    workspace_id: Uuid,
    user_id: i64,
    item_id: Uuid,
    account_id: Uuid,
    key: &str,
) -> laravel::Result<app::rule_feedback::ManualCorrectionOutcome> {
    let input = ManualCorrectionInput {
        workspace_id,
        ingestion_item_id: item_id,
        action_family: "assign_category".into(),
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: None,
        reason: Some("test correction".into()),
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::manual_correction(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn tag_correct(
    workspace_id: Uuid,
    user_id: i64,
    item_id: Uuid,
    tags: Vec<String>,
    key: &str,
) -> laravel::Result<app::rule_feedback::ManualCorrectionOutcome> {
    let input = ManualCorrectionInput {
        workspace_id,
        ingestion_item_id: item_id,
        action_family: "add_tag".into(),
        target_account_id: None,
        target_party_id: None,
        tags: Some(tags),
        reason: Some("tag correction".into()),
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::manual_correction(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn not_this(
    workspace_id: Uuid,
    user_id: i64,
    item_id: Uuid,
    account_id: Uuid,
    key: &str,
) -> laravel::Result<app::rule_feedback::NegativeFeedbackOutcome> {
    let input = NotThisInput {
        workspace_id,
        ingestion_item_id: item_id,
        action_family: "assign_category".into(),
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: None,
        proposal_item_id: None,
        reason: Some("not this account".into()),
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::not_this(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn generate(
    workspace_id: Uuid,
    user_id: i64,
    item_id: Uuid,
    key: &str,
) -> laravel::Result<app::rule_proposals::RuleProposalGenerationOutcome> {
    let input = GenerateRuleProposalsInput {
        workspace_id,
        ingestion_item_ids: vec![item_id],
        rule_version_ids: None,
        submit_for_review: false,
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleProposalService::generate(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn transition_rule(
    workspace_id: Uuid,
    user_id: i64,
    rule_id: Uuid,
    target: BusinessRuleStatus,
    key: &str,
) -> laravel::Result<()> {
    let input = TransitionBusinessRuleInput {
        workspace_id,
        rule_id,
        target_status: target,
        reason: None,
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::transition(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    Ok(())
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

async fn submit_generated(
    workspace_id: Uuid,
    user_id: i64,
    proposal_id: Uuid,
    payload_sha256: String,
    base_state_sha256: String,
    key: &str,
) -> laravel::Result<app::proposals::ProposalOperationOutcome> {
    let input = SubmitProposalInput {
        workspace_id,
        proposal_id,
        expected_payload_sha256: payload_sha256,
        expected_base_state_sha256: base_state_sha256,
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(input, actor(user_id)).await
    })
    .await
}

async fn approve_submitted(
    workspace_id: Uuid,
    user_id: i64,
    submitted: &app::proposals::ProposalOperationOutcome,
    key: &str,
) -> laravel::Result<app::proposals::ApprovalOutcome> {
    let proposal_id = submitted.proposal_id;
    let payload_version_id = submitted.payload_version_id;
    let selected: Vec<Uuid> = db::query!(
        "SELECT id FROM proposal_items
         WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}
         ORDER BY ingestion_item_id, action_family, id"
    )
    .select_as()
    .await?;
    let input = ApprovalRequestInput {
        workspace_id,
        proposal_id,
        payload_version_id,
        payload_sha256: submitted.payload_sha256.clone(),
        base_state_sha256: submitted.base_state_sha256.clone(),
        nonce: submitted.nonce.expect("submitted proposal nonce"),
        selected_proposal_item_ids: selected,
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(workspace_id, input, actor(user_id)).await
    })
    .await
}

async fn create_manual_submitted(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    effects: Vec<ProposalEffectInput>,
) -> laravel::Result<app::proposals::ProposalOperationOutcome> {
    let input = NewProposalInput {
        workspace_id,
        proposal_type: "staged_row_effects".into(),
        idempotency_key: format!("{key}-create"),
        effects,
        agent_provenance: None,
        rule_version_id: None,
        simulation_id: None,
    };
    let created = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(input, actor(user_id)).await
    })
    .await?;
    let submit = SubmitProposalInput {
        workspace_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: created.payload_sha256,
        expected_base_state_sha256: created.base_state_sha256,
        idempotency_key: format!("{key}-submit"),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit, actor(user_id)).await
    })
    .await
}

async fn create_manual_draft(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    effects: Vec<ProposalEffectInput>,
) -> laravel::Result<app::proposals::ProposalOperationOutcome> {
    let input = NewProposalInput {
        workspace_id,
        proposal_type: "staged_row_effects".into(),
        idempotency_key: format!("{key}-create"),
        effects,
        agent_provenance: None,
        rule_version_id: None,
        simulation_id: None,
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(input, actor(user_id)).await
    })
    .await
}

async fn create_financial_account(workspace_id: Uuid, number: &str, name: &str) -> laravel::Result<Uuid> {
    let account_id = custom_account_id(workspace_id, number, &format!("{name} Ledger")).await?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {account_id}, {name}, 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn scope_item_to_financial_account(
    workspace_id: Uuid,
    item_id: Uuid,
    financial_account_id: Uuid,
) -> laravel::Result<()> {
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("item envelope missing"))?;
    db::query!(
        "UPDATE ingestion_envelopes
         SET financial_account_id = {financial_account_id}, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
    )
    .update()
    .await?;
    Ok(())
}

async fn insert_production_evaluation(workspace_id: Uuid, rule_version_id: Uuid, item_id: Uuid) -> laravel::Result<()> {
    let id = str::uuid();
    let input_hash = "0000000000000000000000000000000000000000000000000000000000000000";
    db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {id}, {workspace_id}, NULL, {rule_version_id}, {item_id},
             'no_match', '{{}}'::jsonb, 1, 1, 1, '{{}}'::jsonb, {input_hash}
         )"
    )
    .insert()
    .await?;
    Ok(())
}

async fn add_workspace_member(workspace_id: Uuid, user: &User, role: &str) -> laravel::Result<()> {
    let id = str::uuid();
    let user_id = user.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({id}, {workspace_id}, {user_id}, {role})"
    )
    .insert()
    .await?;
    Ok(())
}

async fn feedback_count(workspace_id: Uuid) -> laravel::Result<i64> {
    db::query!("SELECT COUNT(*)::bigint FROM rule_feedback_events WHERE workspace_id = {workspace_id}")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("feedback count missing"))
}

#[laravel::test]
async fn manual_correction_endpoint_records_feedback_replays_and_resets_readiness(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-manual";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "manual-item").await?;
    let account_id = expense_account_id(ws).await?;
    transition_review_ready(ws, user_id, item_id).await?;
    normalize_envelope_for_item(ws, user_id, item_id).await?;
    transition_commit(ws, user_id, item_id, CommitState::ReadyToCommit, "ready").await?;

    let payload = json!({
        "action_family": "assign_category",
        "target_account_id": account_id,
        "reason": "correct expense account",
        "idempotency_key": "manual-correct-1",
    });
    let response = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&user)
        .json(payload.clone())
        .await;
    response.assert_status(200);
    assert_eq!(
        response.json()["outcome"]["feedback"]["feedback_kind"],
        json!("manual_correction")
    );
    assert_eq!(
        response.json()["outcome"]["feedback"]["prior_source_type"],
        json!("none")
    );
    assert_eq!(response.json()["outcome"]["commit_state_reset"], json!(true));
    assert_eq!(response.json()["outcome"]["commit_readiness_restored"], json!(true));

    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(assigned, Some(account_id));
    let commit_state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(commit_state.as_deref(), Some("ready_to_commit"));
    assert_eq!(feedback_count(ws).await?, 1);

    let replay = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&user)
        .json(payload)
        .await;
    replay.assert_status(200);
    assert_eq!(replay.json()["outcome"]["idempotent_replay"], json!(true));
    assert_eq!(feedback_count(ws).await?, 1);

    let conflict = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&user)
        .json(json!({
            "action_family": "assign_category",
            "target_account_id": null,
            "reason": "different request",
            "idempotency_key": "manual-correct-1",
        }))
        .await;
    conflict.assert_status(409);
    Ok(())
}

#[laravel::test]
async fn consistent_corrections_create_inert_learned_candidate_with_exact_provenance(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-learning";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let first_item = create_item(ws, user_id, "learn-first").await?;
    let second_item = create_item(ws, user_id, "learn-second").await?;

    let first = manual_correct(ws, user_id, first_item, account_id, "learn-correct-1").await?;
    assert!(first.learned_rule.is_none());
    assert_eq!(first.learned_candidate_disposition, "insufficient_consensus");
    let second = manual_correct(ws, user_id, second_item, account_id, "learn-correct-2").await?;
    assert_eq!(second.learned_candidate_disposition, "created");
    let learned = second
        .learned_rule
        .clone()
        .expect("second consistent correction creates candidate");
    assert_eq!(learned.status, "learned");
    assert_eq!(learned.feedback_event_ids.len(), 2);

    #[derive(db::FromRow)]
    struct RuleRow {
        status: String,
        current_enabled_version_id: Option<Uuid>,
    }
    let rule: RuleRow = db::query!(
        "SELECT status, current_enabled_version_id FROM business_rules WHERE workspace_id = {ws} AND id = {learned.rule_id}"
    )
    .select_one_as()
    .await?
    .expect("learned rule row");
    assert_eq!(rule.status, "learned");
    assert_eq!(rule.current_enabled_version_id, None);

    let provenance_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM business_rule_feedback_provenance
         WHERE workspace_id = {ws} AND rule_version_id = {learned.version_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(provenance_count, 2);
    let provenance_events: Vec<Uuid> = db::query!(
        "SELECT feedback_event_id FROM business_rule_feedback_provenance
         WHERE workspace_id = {ws} AND rule_version_id = {learned.version_id} ORDER BY position"
    )
    .select_as()
    .await?;
    assert_eq!(provenance_events, learned.feedback_event_ids);

    let update_attempt = db::query!(
        "UPDATE rule_feedback_events SET reason = 'forged' WHERE workspace_id = {ws} AND id = {first.feedback.id}"
    )
    .update()
    .await;
    assert!(update_attempt.is_err(), "feedback events must be append-only");
    let delete_attempt = db::query!(
        "DELETE FROM business_rule_feedback_provenance WHERE workspace_id = {ws} AND rule_version_id = {learned.version_id}"
    )
    .delete()
    .await;
    assert!(delete_attempt.is_err(), "feedback provenance must be immutable");

    let third_item = create_item(ws, user_id, "learn-third").await?;
    normalize_envelope_for_item(ws, user_id, third_item).await?;
    transition_review_ready(ws, user_id, third_item).await?;
    let generated = generate(ws, user_id, third_item, "learn-generate-inert").await?;
    assert_eq!(generated.evaluation_count, 0);
    assert!(generated.generated_proposals.is_empty());

    let direct_enable = transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Enabled,
        "learn-direct-enable",
    )
    .await;
    assert!(
        direct_enable.is_err(),
        "learned candidates must never auto-enable or skip approval"
    );

    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Suggested,
        "learn-show-suggestion",
    )
    .await?;
    let suggested = generate(ws, user_id, third_item, "learn-generate-suggested").await?;
    assert_eq!(suggested.evaluation_count, 0);
    assert!(suggested.generated_proposals.is_empty());

    transition_rule(ws, user_id, learned.rule_id, BusinessRuleStatus::Draft, "learn-draft").await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::PendingApproval,
        "learn-submit",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Approved,
        "learn-approve",
    )
    .await?;
    let approved = generate(ws, user_id, third_item, "learn-generate-approved").await?;
    assert_eq!(approved.evaluation_count, 0);
    assert!(approved.generated_proposals.is_empty());

    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Enabled,
        "learn-enable",
    )
    .await?;
    let enabled = generate(ws, user_id, third_item, "learn-generate-enabled").await?;
    assert_eq!(enabled.evaluation_count, 1);
    assert_eq!(enabled.generated_proposals.len(), 1);

    let generated_proposal = &enabled.generated_proposals[0];
    let submitted = submit_generated(
        ws,
        user_id,
        generated_proposal.proposal_id,
        generated_proposal.payload_sha256.clone(),
        generated_proposal.base_state_sha256.clone(),
        "learn-rule-submit",
    )
    .await?;
    let approved_application = approve_submitted(ws, user_id, &submitted, "learn-rule-approve").await?;
    assert_eq!(approved_application.status, "applied");
    let corrected_account = custom_account_id(ws, "59996", "Manual Override Expense").await?;
    let override_correction =
        manual_correct(ws, user_id, third_item, corrected_account, "learn-manual-override").await?;
    assert_eq!(override_correction.feedback.prior_source_type, "rule");
    assert_eq!(
        override_correction.feedback.prior_source["rule_ids"],
        json!([learned.rule_id.to_string()])
    );
    let preserved_rule_applications: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM rule_effect_applications WHERE workspace_id = {ws} AND ingestion_item_id = {third_item}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        preserved_rule_applications, 1,
        "manual correction must not rewrite applied-effect history"
    );

    let detail = app
        .get(format!("/w/{slug}/rules/{}", learned.rule_id))
        .acting_as(&user)
        .await;
    detail.assert_status(200);
    let detail_json = detail.json();
    let provenance = detail_json["feedback_provenance"]
        .as_array()
        .expect("feedback provenance chain");
    assert_eq!(provenance.len(), 2);
    assert_eq!(provenance[0]["feedback_event_id"], json!(first.feedback.id.to_string()));
    assert_eq!(provenance[0]["ingestion_item_id"], json!(first_item.to_string()));
    assert_eq!(provenance[0]["rule_version_id"], json!(learned.version_id.to_string()));
    assert_eq!(provenance[0]["rule_version_number"], json!(1));
    assert_eq!(provenance[0]["rule_canonical_sha256"], json!(learned.canonical_sha256));
    assert_eq!(provenance[0]["row_index"], json!(0));
    assert_eq!(provenance[0]["external_line_id"], json!("learn-first"));
    assert!(provenance[0]["envelope_id"].is_string());
    assert!(provenance[0]["extraction_id"].is_null());
    assert!(provenance[0]["page"].is_null());
    assert!(provenance[0]["bbox"].is_null());
    Ok(())
}

#[laravel::test]
async fn aggregation_is_latest_value_deterministic_and_conflicts_do_not_materialize(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-conflict";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_a = expense_account_id(ws).await?;
    let account_b = custom_account_id(ws, "59999", "Feedback Suspense").await?;
    let first_item = create_item(ws, user_id, "conflict-first").await?;
    let second_item = create_item(ws, user_id, "conflict-second").await?;

    manual_correct(ws, user_id, first_item, account_a, "conflict-a1").await?;
    let conflicting = manual_correct(ws, user_id, second_item, account_b, "conflict-b1").await?;
    assert!(conflicting.learned_rule.is_none());
    assert_eq!(conflicting.learned_candidate_disposition, "conflicting_latest_values");
    assert_eq!(
        db::query!("SELECT COUNT(*)::bigint FROM business_rules WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .unwrap_or(0),
        0
    );

    let third_item = create_item(ws, user_id, "conflict-third").await?;
    let third_initial = manual_correct(ws, user_id, third_item, account_b, "conflict-b1-third").await?;
    assert_eq!(third_initial.learned_candidate_disposition, "conflicting_latest_values");

    let converged = manual_correct(ws, user_id, first_item, account_b, "conflict-b2").await?;
    let learned = converged.learned_rule.expect("latest consistent corrections aggregate");
    assert_eq!(learned.status, "learned");
    assert_eq!(learned.feedback_event_ids.len(), 3);
    assert!(learned.feedback_event_ids.contains(&converged.feedback.id));
    let canonical_ast: String = db::query!(
        "SELECT canonical_ast_json FROM business_rule_versions WHERE workspace_id = {ws} AND id = {learned.version_id}"
    )
    .scalar()
    .await?
    .expect("learned canonical AST");
    let actions: Value = serde_json::from_str(&canonical_ast).map_err(laravel::Error::from)?;
    assert_eq!(
        actions["actions"][0]["target_account_id"]
            .as_str()
            .expect("target account"),
        account_b.to_string()
    );

    let fourth_item = create_item(ws, user_id, "conflict-fourth").await?;
    let additional = manual_correct(ws, user_id, fourth_item, account_b, "conflict-b3").await?;
    assert!(
        additional.learned_rule.is_none(),
        "one immutable candidate snapshot per feedback group"
    );
    assert_eq!(additional.learned_candidate_disposition, "already_exists");
    assert_eq!(
        additional
            .aggregation
            .candidate
            .as_ref()
            .map(|candidate| candidate.rule_id),
        Some(learned.rule_id)
    );
    assert_eq!(additional.aggregation.positive_item_count, 4);
    assert_eq!(additional.aggregation.threshold, 2);
    assert_eq!(
        db::query!("SELECT COUNT(*)::bigint FROM business_rules WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .unwrap_or(0),
        1
    );
    Ok(())
}

#[laravel::test]
async fn negative_feedback_is_recorded_without_staging_mutation_or_silent_filtering(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-negative";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let first_item = create_item(ws, user_id, "negative-first").await?;
    let second_item = create_item(ws, user_id, "negative-second").await?;

    manual_correct(ws, user_id, first_item, account_id, "negative-correct-1").await?;
    let negative = not_this(ws, user_id, first_item, account_id, "negative-not-this").await?;
    assert_eq!(negative.feedback.polarity, "negative");
    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {first_item}"
    )
    .scalar()
    .await?;
    assert_eq!(assigned, Some(account_id), "negative feedback must not mutate staging");

    manual_correct(ws, user_id, second_item, account_id, "negative-correct-2").await?;
    let reaffirmed = manual_correct(ws, user_id, first_item, account_id, "negative-correct-3").await?;
    assert!(
        reaffirmed.learned_rule.is_some(),
        "negative feedback must not silently filter later explicit consistent corrections"
    );

    let history = app
        .get(format!("/w/{slug}/ingestion/items/{first_item}/feedback"))
        .acting_as(&user)
        .await;
    history.assert_status(200);
    let history_json = history.json();
    let events = history_json["events"].as_array().expect("item feedback history");
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["polarity"], json!("positive"));
    assert_eq!(events[1]["polarity"], json!("negative"));
    assert_eq!(events[1]["feedback_kind"], json!("not_this"));
    assert_eq!(events[2]["polarity"], json!("positive"));
    assert!(events[0]["feedback_sequence"].as_i64() < events[1]["feedback_sequence"].as_i64());
    assert!(events[1]["feedback_sequence"].as_i64() < events[2]["feedback_sequence"].as_i64());
    Ok(())
}

#[laravel::test]
async fn manual_correction_cancels_overlapping_pending_proposal_with_manual_provenance(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-invalidate";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let wrong_account = expense_account_id(ws).await?;
    let corrected_account = custom_account_id(ws, "59998", "Corrected Expense").await?;
    let item_id = create_item(ws, user_id, "invalidate-item").await?;
    let proposal = create_manual_submitted(
        ws,
        user_id,
        "invalidate-proposal",
        vec![category_effect(item_id, wrong_account)],
    )
    .await?;

    let outcome = manual_correct(ws, user_id, item_id, corrected_account, "invalidate-correction").await?;
    assert_eq!(outcome.cancelled_proposal_ids, vec![proposal.proposal_id]);
    assert_eq!(outcome.feedback.prior_source_type, "manual");
    assert_eq!(outcome.feedback.prior_value["id"], json!(wrong_account.to_string()));

    let status: Option<String> =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws} AND id = {proposal.proposal_id}")
            .scalar()
            .await?;
    assert_eq!(status.as_deref(), Some("cancelled"));
    let item_outcome: Option<String> = db::query!(
        "SELECT outcome_status FROM proposal_items WHERE workspace_id = {ws} AND proposal_id = {proposal.proposal_id}"
    )
    .scalar()
    .await?;
    assert_eq!(item_outcome.as_deref(), Some("cancelled"));
    Ok(())
}

#[laravel::test]
async fn proposal_rejection_records_negative_feedback_and_exactly_replays(app: Application) -> laravel::Result<()> {
    let slug = "feedback-reject";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let item_id = create_item(ws, user_id, "reject-item").await?;
    let proposal = create_manual_submitted(
        ws,
        user_id,
        "reject-proposal",
        vec![category_effect(item_id, account_id)],
    )
    .await?;

    let response = app
        .post(format!("/w/{slug}/proposals/{}/reject", proposal.proposal_id))
        .acting_as(&user)
        .json(json!({"reason": "wrong expense", "idempotency_key": "reject-proposal-1"}))
        .await;
    response.assert_status(200);
    assert_eq!(response.json()["outcome"]["status"], json!("rejected"));
    assert_eq!(
        response.json()["outcome"]["feedback"][0]["feedback_kind"],
        json!("proposal_rejection")
    );
    assert_eq!(response.json()["outcome"]["feedback"][0]["polarity"], json!("negative"));
    assert_eq!(feedback_count(ws).await?, 1);

    let status: Option<String> =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws} AND id = {proposal.proposal_id}")
            .scalar()
            .await?;
    assert_eq!(status.as_deref(), Some("rejected"));
    let item_outcome: Option<String> = db::query!(
        "SELECT outcome_status FROM proposal_items WHERE workspace_id = {ws} AND proposal_id = {proposal.proposal_id}"
    )
    .scalar()
    .await?;
    assert_eq!(item_outcome.as_deref(), Some("rejected_by_user"));

    let replay = app
        .post(format!("/w/{slug}/proposals/{}/reject", proposal.proposal_id))
        .acting_as(&user)
        .json(json!({"reason": "wrong expense", "idempotency_key": "reject-proposal-1"}))
        .await;
    replay.assert_status(200);
    assert_eq!(replay.json()["outcome"]["idempotent_replay"], json!(true));
    assert_eq!(feedback_count(ws).await?, 1);
    Ok(())
}

#[laravel::test]
async fn commit_frozen_rows_and_cross_workspace_access_fail_closed(app: Application) -> laravel::Result<()> {
    let slug = "feedback-freeze";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "freeze-item").await?;
    let account_id = expense_account_id(ws).await?;
    transition_review_ready(ws, user_id, item_id).await?;
    normalize_envelope_for_item(ws, user_id, item_id).await?;
    transition_commit(ws, user_id, item_id, CommitState::ReadyToCommit, "freeze-ready").await?;
    transition_commit(ws, user_id, item_id, CommitState::CommitInProgress, "freeze-progress").await?;

    let frozen = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&user)
        .json(json!({
            "action_family": "assign_category",
            "target_account_id": account_id,
            "idempotency_key": "freeze-correction",
        }))
        .await;
    frozen.assert_status(422);
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 0);

    let other_slug = "feedback-other";
    let response = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": other_slug,
            "slug": other_slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    let cross = app
        .post(format!("/w/{other_slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&user)
        .json(json!({
            "action_family": "assign_category",
            "target_account_id": account_id,
            "idempotency_key": "cross-correction",
        }))
        .await;
    cross.assert_status(404);
    assert_eq!(feedback_count(ws).await?, 0);
    Ok(())
}

#[laravel::test]
async fn repeated_manual_correction_preserves_exact_manual_provenance(app: Application) -> laravel::Result<()> {
    let slug = "feedback-manual-provenance";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_a = expense_account_id(ws).await?;
    let account_b = custom_account_id(ws, "59997", "Manual Provenance Expense").await?;
    let item_id = create_item(ws, user_id, "manual-provenance-item").await?;

    let first = manual_correct(ws, user_id, item_id, account_a, "manual-provenance-1").await?;
    let second = manual_correct(ws, user_id, item_id, account_b, "manual-provenance-2").await?;
    assert_eq!(second.feedback.prior_source_type, "manual");
    assert_eq!(
        second.feedback.prior_source["feedback_event_id"],
        json!(first.feedback.id.to_string())
    );
    assert_eq!(second.feedback.prior_value["id"], json!(account_a.to_string()));
    Ok(())
}

#[laravel::test]
async fn party_and_unicode_tag_corrections_use_canonical_values(app: Application) -> laravel::Result<()> {
    let slug = "feedback-party-tags";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "party-tags-item").await?;
    let party_id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type)
         VALUES ({party_id}, {ws}, 'Hilltop Vendor', 'vendor')"
    )
    .insert()
    .await?;

    let party_input = ManualCorrectionInput {
        workspace_id: ws,
        ingestion_item_id: item_id,
        action_family: "assign_party".into(),
        target_account_id: None,
        target_party_id: Some(party_id),
        tags: None,
        reason: None,
        idempotency_key: "party-correction".into(),
    };
    let party = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::manual_correction(party_input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(party.feedback.new_value["id"], json!(party_id.to_string()));

    let tag_input = ManualCorrectionInput {
        workspace_id: ws,
        ingestion_item_id: item_id,
        action_family: "add_tag".into(),
        target_account_id: None,
        target_party_id: None,
        tags: Some(vec![
            "  Café\tFUEL  ".into(),
            "café fuel".into(),
            "Vendor:Hilltop".into(),
        ]),
        reason: None,
        idempotency_key: "tag-correction".into(),
    };
    let tag = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::manual_correction(tag_input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(tag.feedback.new_value["tags"], json!(["café fuel", "vendor:hilltop"]));
    let stored_tags: Option<Value> = db::query!(
        "SELECT tags FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(
        stored_tags.expect("tags assignment"),
        json!(["café fuel", "vendor:hilltop"])
    );
    Ok(())
}

#[laravel::test]
async fn feedback_rows_are_workspace_scoped_under_force_rls(app: Application) -> laravel::Result<()> {
    let slug = "feedback-rls";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "rls-item").await?;
    let account_id = expense_account_id(ws).await?;
    manual_correct(ws, user_id, item_id, account_id, "rls-correction").await?;
    assert_eq!(feedback_count(ws).await?, 1);

    let other_slug = "feedback-rls-other";
    let response = app
        .post("/workspaces")
        .acting_as(&user)
        .json(json!({
            "name": other_slug,
            "slug": other_slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    let other_ws: Uuid = response.json()["workspace"]["id"].as_str().unwrap().parse().unwrap();
    let visible_count = with_workspace_context(other_ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        feedback_count(ws).await
    })
    .await?;
    assert_eq!(
        visible_count, 0,
        "force RLS must hide another workspace's feedback events"
    );
    Ok(())
}

#[laravel::test]
async fn not_this_can_reference_exact_pending_proposal_effect(app: Application) -> laravel::Result<()> {
    let slug = "feedback-not-this-proposal";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let item_id = create_item(ws, user_id, "not-this-proposal-item").await?;
    let proposal = create_manual_submitted(
        ws,
        user_id,
        "not-this-proposal",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let proposal_item_id: Uuid = db::query!(
        "SELECT id FROM proposal_items WHERE workspace_id = {ws} AND proposal_id = {proposal.proposal_id} LIMIT 1"
    )
    .scalar()
    .await?
    .expect("proposal item");

    let input = NotThisInput {
        workspace_id: ws,
        ingestion_item_id: item_id,
        action_family: "assign_category".into(),
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: None,
        proposal_item_id: Some(proposal_item_id),
        reason: Some("not this proposal effect".into()),
        idempotency_key: "not-this-proposal-feedback".into(),
    };
    let outcome = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::not_this(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(outcome.feedback.feedback_kind, "not_this");
    assert_eq!(outcome.feedback.polarity, "negative");
    assert_eq!(
        outcome.feedback.prior_source["proposal_item_id"],
        json!(proposal_item_id.to_string())
    );
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 0);
    Ok(())
}

#[laravel::test]
async fn edited_candidate_versions_inherit_immutable_feedback_provenance(app: Application) -> laravel::Result<()> {
    let slug = "feedback-provenance-inheritance";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let first_item = create_item(ws, user_id, "inherit-first").await?;
    let second_item = create_item(ws, user_id, "inherit-second").await?;
    manual_correct(ws, user_id, first_item, account_id, "inherit-correct-1").await?;
    let second = manual_correct(ws, user_id, second_item, account_id, "inherit-correct-2").await?;
    let learned = second.learned_rule.expect("learned candidate");

    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Suggested,
        "inherit-suggest",
    )
    .await?;
    let canonical_ast_json: String = db::query!(
        "SELECT canonical_ast_json FROM business_rule_versions WHERE workspace_id = {ws} AND id = {learned.version_id}"
    )
    .scalar()
    .await?
    .expect("candidate version AST");
    let mut ast: Value = serde_json::from_str(&canonical_ast_json).map_err(laravel::Error::from)?;
    ast["actions"].as_array_mut().expect("actions").push(json!({
        "family": "add_tag",
        "tags": ["human-reviewed"]
    }));
    let edit_input = EditBusinessRuleInput {
        workspace_id: ws,
        rule_id: learned.rule_id,
        priority: 0,
        ast,
        provenance_summary: json!({"source": "human edit of learned candidate"}),
        idempotency_key: "inherit-edit".into(),
    };
    let edited = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit_input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_ne!(edited.version_id, learned.version_id);
    let inherited_events: Vec<Uuid> = db::query!(
        "SELECT feedback_event_id FROM business_rule_feedback_provenance
         WHERE workspace_id = {ws} AND rule_version_id = {edited.version_id} ORDER BY position"
    )
    .select_as()
    .await?;
    assert_eq!(inherited_events, learned.feedback_event_ids);

    let edited_canonical_ast_json: String = db::query!(
        "SELECT canonical_ast_json FROM business_rule_versions WHERE workspace_id = {ws} AND id = {edited.version_id}"
    )
    .scalar()
    .await?
    .expect("edited candidate version AST");
    let mut second_ast: Value = serde_json::from_str(&edited_canonical_ast_json).map_err(laravel::Error::from)?;
    second_ast["actions"].as_array_mut().expect("actions").push(json!({
        "family": "add_tag",
        "tags": ["second-edit"]
    }));
    let second_edit_input = EditBusinessRuleInput {
        workspace_id: ws,
        rule_id: learned.rule_id,
        priority: 0,
        ast: second_ast,
        provenance_summary: json!({"source": "second human edit of learned candidate"}),
        idempotency_key: "inherit-edit-second".into(),
    };
    let second_edited = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(second_edit_input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    let second_inherited_events: Vec<Uuid> = db::query!(
        "SELECT feedback_event_id FROM business_rule_feedback_provenance
         WHERE workspace_id = {ws} AND rule_version_id = {second_edited.version_id} ORDER BY position"
    )
    .select_as()
    .await?;
    assert_eq!(second_inherited_events, learned.feedback_event_ids);
    Ok(())
}

#[laravel::test]
async fn clearing_tags_is_valid_feedback_but_never_creates_noop_candidate(app: Application) -> laravel::Result<()> {
    let slug = "feedback-clear-tags";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let first_item = create_item(ws, user_id, "clear-tags-first").await?;
    let second_item = create_item(ws, user_id, "clear-tags-second").await?;
    for (item_id, seed_id) in [(first_item, str::uuid()), (second_item, str::uuid())] {
        let tags = json!(["seed"]);
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, tags)
             VALUES ({seed_id}, {ws}, {item_id}, {tags})"
        )
        .insert()
        .await?;
    }

    let first = tag_correct(ws, user_id, first_item, vec![], "clear-tags-first-correction").await?;
    assert_eq!(first.learned_candidate_disposition, "cleared_value");
    let second = tag_correct(ws, user_id, second_item, vec![], "clear-tags-second-correction").await?;
    assert_eq!(second.learned_candidate_disposition, "cleared_value");
    assert!(second.learned_rule.is_none());
    assert_eq!(
        db::query!("SELECT COUNT(*)::bigint FROM business_rules WHERE workspace_id = {ws}")
            .scalar()
            .await?
            .unwrap_or(0),
        0,
        "empty tag consensus must not create an invalid no-op learned action"
    );
    let stored_tags: Option<Value> = db::query!(
        "SELECT tags FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {second_item}"
    )
    .scalar()
    .await?;
    assert_eq!(stored_tags, Some(json!([])));
    Ok(())
}

#[laravel::test]
async fn reconciliation_statement_rows_are_excluded_from_v1_feedback(app: Application) -> laravel::Result<()> {
    let slug = "feedback-recon-excluded";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_reconciliation_item(ws, user_id, "recon-feedback-item").await?;
    normalize_envelope_for_item(ws, user_id, item_id).await?;
    transition_review_ready(ws, user_id, item_id).await?;
    let account_id = expense_account_id(ws).await?;

    let correction = manual_correct(ws, user_id, item_id, account_id, "recon-correct").await;
    assert!(
        correction.is_err(),
        "reconciliation rows are outside v1 correction feedback"
    );
    let negative = not_this(ws, user_id, item_id, account_id, "recon-not-this").await;
    assert!(
        negative.is_err(),
        "reconciliation rows are outside v1 negative feedback"
    );
    assert_eq!(feedback_count(ws).await?, 0);
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 0, "rejected feedback must not mutate staging");
    Ok(())
}

#[laravel::test]
async fn negative_feedback_on_commit_frozen_row_is_recorded_without_mutation(app: Application) -> laravel::Result<()> {
    let slug = "feedback-frozen-negative";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "frozen-negative-item").await?;
    let account_id = expense_account_id(ws).await?;
    manual_correct(ws, user_id, item_id, account_id, "frozen-negative-correct").await?;
    transition_review_ready(ws, user_id, item_id).await?;
    normalize_envelope_for_item(ws, user_id, item_id).await?;
    transition_commit(
        ws,
        user_id,
        item_id,
        CommitState::ReadyToCommit,
        "frozen-negative-ready",
    )
    .await?;
    transition_commit(
        ws,
        user_id,
        item_id,
        CommitState::CommitInProgress,
        "frozen-negative-progress",
    )
    .await?;

    let negative = not_this(ws, user_id, item_id, account_id, "frozen-negative-not-this").await?;
    assert_eq!(negative.feedback.polarity, "negative");
    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(
        assigned,
        Some(account_id),
        "negative feedback must not mutate frozen staging"
    );
    let commit_state: Option<String> =
        db::query!("SELECT commit_state FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id}")
            .scalar()
            .await?;
    assert_eq!(commit_state.as_deref(), Some("commit_in_progress"));
    Ok(())
}

#[laravel::test]
async fn production_evaluations_require_current_enabled_version_and_candidate_simulation_is_inert(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-production-inert-db";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let first_item = create_item(ws, user_id, "inert-db-first").await?;
    let second_item = create_item(ws, user_id, "inert-db-second").await?;
    manual_correct(ws, user_id, first_item, account_id, "inert-db-correct-1").await?;
    let second = manual_correct(ws, user_id, second_item, account_id, "inert-db-correct-2").await?;
    let learned = second.learned_rule.clone().expect("learned candidate");

    let forged = insert_production_evaluation(ws, learned.version_id, first_item).await;
    assert!(
        forged.is_err(),
        "direct-SQL production evaluation for a learned candidate must fail"
    );
    assert!(
        forged
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("current enabled business rule version")
    );

    let second_draft = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(
            NewBusinessRuleInput {
                workspace_id: ws,
                owner_user_id: Some(user_id),
                origin: app::rules::RuleOrigin::Workspace,
                priority: 0,
                initial_status: BusinessRuleStatus::Draft,
                ast: json!({
                    "schema_version": 1,
                    "evaluator_version": 1,
                    "normalizer_version": 1,
                    "condition": {"all": [{"field": "description_normalized", "op": "eq", "value": "other simulation draft"}]},
                    "actions": [{"family": "assign_category", "target_account_id": account_id.to_string()}],
                }),
                provenance_summary: json!({}),
                agent_provenance: None,
                idempotency_key: "simulation-second-draft".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    transition_rule(
        ws,
        user_id,
        second_draft.rule_id,
        BusinessRuleStatus::PendingApproval,
        "production-rule-submit",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        second_draft.rule_id,
        BusinessRuleStatus::Approved,
        "production-rule-approve",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        second_draft.rule_id,
        BusinessRuleStatus::Enabled,
        "production-rule-enable",
    )
    .await?;
    let cohort_simulation = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(
            NewRuleSimulationInput {
                workspace_id: ws,
                rule_version_ids: vec![learned.version_id, second_draft.version_id],
                ingestion_item_ids: vec![first_item],
                expires_in_seconds: 3600,
                idempotency_key: "candidate-cohort-forbidden".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await;
    assert!(
        cohort_simulation
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("isolated single-version")
    );

    let production_simulation = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(
            NewRuleSimulationInput {
                workspace_id: ws,
                rule_version_ids: vec![second_draft.version_id],
                ingestion_item_ids: vec![first_item],
                expires_in_seconds: 3600,
                idempotency_key: "production-rule-simulation".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    assert!(!production_simulation.inert_preview);

    let simulation = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(
            NewRuleSimulationInput {
                workspace_id: ws,
                rule_version_ids: vec![learned.version_id],
                ingestion_item_ids: vec![first_item],
                expires_in_seconds: 3600,
                idempotency_key: "candidate-inert-preview".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    assert!(
        simulation.inert_preview,
        "candidate simulation must be labeled inert-preview"
    );
    let stored_inert: bool = db::query!(
        "SELECT inert_preview FROM rule_simulations WHERE workspace_id = {ws} AND id = {simulation.simulation_id}"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    assert!(stored_inert);
    let tamper_simulation = db::query!(
        "UPDATE rule_simulations SET inert_preview = FALSE WHERE workspace_id = {ws} AND id = {simulation.simulation_id}"
    )
    .statement()
    .await;
    assert!(
        tamper_simulation
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("immutable reproducibility snapshots")
    );
    let forged_simulation_id = str::uuid();
    let source_simulation_id = simulation.simulation_id;
    let forged_simulation = db::query!(
        "INSERT INTO rule_simulations (
             id, workspace_id, schema_version, evaluator_version, normalizer_version,
             workspace_timezone, workspace_currency, canonical_snapshot_json, snapshot_sha256,
             input_rows_json, rule_snapshots_json, target_snapshots_json, inert_preview, expires_at,
             actor_type, actor_user_id, correlation_id
         )
         SELECT {forged_simulation_id}, workspace_id, schema_version, evaluator_version, normalizer_version,
                workspace_timezone, workspace_currency, canonical_snapshot_json, snapshot_sha256,
                input_rows_json, rule_snapshots_json, target_snapshots_json, FALSE, expires_at,
                actor_type, actor_user_id, correlation_id
         FROM rule_simulations
         WHERE workspace_id = {ws} AND id = {source_simulation_id}"
    )
    .insert()
    .await;
    let forged_simulation_error = forged_simulation
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        forged_simulation_error.contains("inert_preview marker"),
        "direct-SQL unmarked candidate simulation must fail: {forged_simulation_error}"
    );

    let cross_simulation_evaluation_id = str::uuid();
    let production_simulation_id = production_simulation.simulation_id;
    let candidate_version_id = learned.version_id;
    let cross_simulation_evaluation = db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version
         )
         SELECT {cross_simulation_evaluation_id}, workspace_id, simulation_id, {candidate_version_id}, ingestion_item_id,
                outcome, output_json, schema_version, evaluator_version, normalizer_version
           FROM rule_evaluations
          WHERE workspace_id = {ws}
            AND simulation_id = {production_simulation_id}
            AND rule_version_id = {second_draft.version_id}
          LIMIT 1"
    )
    .insert()
    .await;
    let cross_simulation_error = cross_simulation_evaluation
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        cross_simulation_error.contains("present in the simulation snapshot"),
        "candidate evaluation must not attach to a production simulation: {cross_simulation_error}"
    );

    let simulation_evaluation_id: Uuid = db::query!(
        "SELECT id FROM rule_evaluations
         WHERE workspace_id = {ws} AND simulation_id = {simulation.simulation_id} AND rule_version_id = {learned.version_id}
         LIMIT 1"
    )
    .scalar()
    .await?
    .expect("candidate simulation evaluation");
    let draft = create_manual_draft(
        ws,
        user_id,
        "inert-preview-proposal",
        vec![category_effect(first_item, account_id)],
    )
    .await?;
    #[derive(db::FromRow)]
    struct ProposalItemRef {
        id: Uuid,
        payload_version_id: Uuid,
    }
    let proposal_item: ProposalItemRef = db::query!(
        "SELECT id, payload_version_id FROM proposal_items
         WHERE workspace_id = {ws} AND proposal_id = {draft.proposal_id} AND ingestion_item_id = {first_item}
         LIMIT 1"
    )
    .select_one_as()
    .await?
    .expect("proposal item reference");
    let forged_link_id = str::uuid();
    let correlation_id = str::uuid();
    let provenance_hash = "0000000000000000000000000000000000000000000000000000000000000000";
    let payload_version_id = proposal_item.payload_version_id;
    let proposal_item_id = proposal_item.id;
    let proposal_id = draft.proposal_id;
    let version_id = learned.version_id;
    let simulation_proposal_link = db::query!(
        "INSERT INTO rule_proposal_items (
             id, workspace_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
             payload_version_id, ingestion_item_id, action_family, intended_diff_json,
             canonical_provenance_sha256, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {forged_link_id}, {ws}, {simulation_evaluation_id}, {version_id}, {proposal_id}, {proposal_item_id},
             {payload_version_id}, {first_item}, 'assign_category', '{{}}'::jsonb,
             {provenance_hash}, 'user', {user_id}, {correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        simulation_proposal_link
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("production rule evaluations"),
        "candidate simulation output must not seed proposal provenance"
    );

    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Suggested,
        "inert-db-suggest",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Draft,
        "inert-db-draft",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::PendingApproval,
        "inert-db-submit",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Approved,
        "inert-db-approve",
    )
    .await?;
    transition_rule(
        ws,
        user_id,
        learned.rule_id,
        BusinessRuleStatus::Enabled,
        "inert-db-enable",
    )
    .await?;
    insert_production_evaluation(ws, learned.version_id, first_item).await?;
    Ok(())
}

#[laravel::test]
async fn forged_feedback_provenance_is_rejected_and_cannot_suppress_learning(app: Application) -> laravel::Result<()> {
    let slug = "feedback-provenance-integrity";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let first_item = create_item(ws, user_id, "provenance-first").await?;
    let second_item = create_item(ws, user_id, "provenance-second").await?;
    let first = manual_correct(ws, user_id, first_item, account_id, "provenance-correct-1").await?;

    let unrelated = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(
            NewBusinessRuleInput {
                workspace_id: ws,
                owner_user_id: Some(user_id),
                origin: app::rules::RuleOrigin::Workspace,
                priority: 0,
                initial_status: BusinessRuleStatus::Draft,
                ast: json!({
                    "schema_version": 1,
                    "evaluator_version": 1,
                    "normalizer_version": 1,
                    "condition": {"all": [{"field": "description_normalized", "op": "eq", "value": "unrelated rule"}]},
                    "actions": [{"family": "assign_category", "target_account_id": account_id.to_string()}],
                }),
                provenance_summary: json!({}),
                agent_provenance: None,
                idempotency_key: "unrelated-provenance-rule".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    let forged_id = str::uuid();
    let feedback_event_id = first.feedback.id;
    let unrelated_rule_id = unrelated.rule_id;
    let unrelated_version_id = unrelated.version_id;
    let forged = db::query!(
        "INSERT INTO business_rule_feedback_provenance (
             id, workspace_id, rule_id, rule_version_id, feedback_event_id, position
         ) VALUES ({forged_id}, {ws}, {unrelated_rule_id}, {unrelated_version_id}, {feedback_event_id}, 1)"
    )
    .insert()
    .await;
    let forged_error = forged.err().map(|error| error.to_string()).unwrap_or_default();
    assert!(
        forged_error.contains("system-created correction-feedback candidate"),
        "forged user-rule provenance must be rejected: {forged_error}"
    );

    let second = manual_correct(ws, user_id, second_item, account_id, "provenance-correct-2").await?;
    assert_eq!(second.learned_candidate_disposition, "created");
    assert!(second.learned_rule.is_some());
    Ok(())
}

#[laravel::test]
async fn overlapping_draft_corrections_fail_closed_without_arbitrary_prior_attribution(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-overlap-fail-closed";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let item_id = create_item(ws, user_id, "overlap-item").await?;
    let account_id = expense_account_id(ws).await?;
    create_manual_draft(
        ws,
        user_id,
        "overlap-draft-a",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    create_manual_draft(
        ws,
        user_id,
        "overlap-draft-b",
        vec![category_effect(item_id, account_id)],
    )
    .await?;

    let correction = manual_correct(ws, user_id, item_id, account_id, "overlap-correction").await;
    assert!(
        correction.is_err(),
        "multiple overlapping active effects must fail closed"
    );
    assert!(
        correction
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("multiple overlapping active proposal effects")
    );
    assert_eq!(feedback_count(ws).await?, 0);
    let assigned_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM ingestion_item_staging_assignments WHERE workspace_id = {ws} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assigned_count, 0);
    Ok(())
}

#[laravel::test]
async fn revised_inactive_payload_effects_do_not_cancel_or_supply_prior_provenance(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-inactive-payload";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let original_item = create_item(ws, user_id, "inactive-original").await?;
    let revised_item = create_item(ws, user_id, "inactive-revised").await?;
    let account_id = expense_account_id(ws).await?;
    let draft = create_manual_draft(
        ws,
        user_id,
        "inactive-draft",
        vec![category_effect(original_item, account_id)],
    )
    .await?;
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(
            ReviseProposalInput {
                workspace_id: ws,
                proposal_id: draft.proposal_id,
                idempotency_key: "inactive-revise".into(),
                effects: vec![category_effect(revised_item, account_id)],
            },
            actor(user_id),
        )
        .await
    })
    .await?;

    let correction = manual_correct(ws, user_id, original_item, account_id, "inactive-correction").await?;
    assert!(correction.cancelled_proposal_ids.is_empty());
    assert_eq!(correction.feedback.prior_source_type, "none");
    Ok(())
}

#[laravel::test]
async fn long_descriptions_and_idempotency_squatting_do_not_roll_back_valid_corrections(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-nonblocking-candidates";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let long_description = "LONG DESCRIPTION ".repeat(80);
    let long_normalized = long_description.to_lowercase();
    let first_long =
        create_item_with_description(ws, user_id, "long-first", &long_description, &long_normalized).await?;
    let second_long =
        create_item_with_description(ws, user_id, "long-second", &long_description, &long_normalized).await?;
    manual_correct(ws, user_id, first_long, account_id, "long-correct-1").await?;
    let second = manual_correct(ws, user_id, second_long, account_id, "long-correct-2").await?;
    assert_eq!(second.learned_candidate_disposition, "unrepresentable");
    assert!(second.learned_rule.is_none());
    assert_eq!(feedback_count(ws).await?, 2);

    let first = create_item(ws, user_id, "squat-first").await?;
    let second_item = create_item(ws, user_id, "squat-second").await?;
    let first_outcome = manual_correct(ws, user_id, first, account_id, "squat-correct-1").await?;
    let group_key = first_outcome.feedback.feedback_group_key;
    let key = format!("learned-feedback:{group_key}");
    let operation_id = str::uuid();
    db::query!(
        "INSERT INTO business_rule_operation_idempotency (
             id, workspace_id, rule_id, operation, idempotency_key, canonical_request_json, result_json
         ) VALUES (
             {operation_id}, {ws}, NULL, 'create', {key}, 'squatted', '{{}}'::jsonb
         )"
    )
    .insert()
    .await?;
    let squatted = manual_correct(ws, user_id, second_item, account_id, "squat-correct-2").await?;
    assert_eq!(squatted.learned_candidate_disposition, "idempotency_conflict");
    assert!(squatted.learned_rule.is_none());
    assert_eq!(feedback_count(ws).await?, 4);

    let reserved_user_create = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(
            NewBusinessRuleInput {
                workspace_id: ws,
                owner_user_id: Some(user_id),
                origin: app::rules::RuleOrigin::Workspace,
                priority: 0,
                initial_status: BusinessRuleStatus::Draft,
                ast: json!({
                    "schema_version": 1,
                    "evaluator_version": 1,
                    "normalizer_version": 1,
                    "condition": {"all": [{"field": "description_normalized", "op": "eq", "value": "never matching"}]},
                    "actions": [{"family": "assign_category", "target_account_id": account_id.to_string()}],
                }),
                provenance_summary: json!({}),
                agent_provenance: None,
                idempotency_key: "learned-feedback:user-squat".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await;
    assert!(
        reserved_user_create
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
            .contains("reserved")
    );
    Ok(())
}

#[laravel::test]
async fn financial_account_scopes_feedback_groups_candidates_and_readback_contracts(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-account-scope";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let account_id = expense_account_id(ws).await?;
    let bank_a = create_financial_account(ws, "51010", "Bank A").await?;
    let bank_b = create_financial_account(ws, "51020", "Bank B").await?;
    let first_a = create_item(ws, user_id, "scope-a-first").await?;
    let second_a = create_item(ws, user_id, "scope-a-second").await?;
    let first_b = create_item(ws, user_id, "scope-b-first").await?;
    scope_item_to_financial_account(ws, first_a, bank_a).await?;
    scope_item_to_financial_account(ws, second_a, bank_a).await?;
    scope_item_to_financial_account(ws, first_b, bank_b).await?;

    let first = manual_correct(ws, user_id, first_a, account_id, "scope-a-correct-1").await?;
    let cross_account = manual_correct(ws, user_id, first_b, account_id, "scope-b-correct-1").await?;
    assert_ne!(
        first.feedback.feedback_group_key,
        cross_account.feedback.feedback_group_key
    );
    assert_eq!(cross_account.learned_candidate_disposition, "insufficient_consensus");
    assert_eq!(first.feedback.financial_account_id, Some(bank_a));
    assert_eq!(cross_account.feedback.financial_account_id, Some(bank_b));

    let second = manual_correct(ws, user_id, second_a, account_id, "scope-a-correct-2").await?;
    assert_eq!(second.learned_candidate_disposition, "created");
    let learned = second.learned_rule.clone().expect("account-scoped candidate");
    let canonical: String = db::query!(
        "SELECT canonical_ast_json FROM business_rule_versions WHERE workspace_id = {ws} AND id = {learned.version_id}"
    )
    .scalar()
    .await?
    .expect("candidate canonical AST");
    assert!(canonical.contains("financial_account_id"));
    assert!(canonical.contains(&bank_a.to_string()));

    let detail = app
        .get(format!("/w/{slug}/ingestion/items/{first_a}"))
        .acting_as(&user)
        .await;
    detail.assert_status(200);
    let detail_json = detail.json();
    assert_eq!(
        detail_json["staging_assignment"]["assigned_account_id"],
        json!(account_id.to_string())
    );
    assert!(detail_json["open_proposal_effects"].is_array());

    let group_key = first.feedback.feedback_group_key;
    let group = app
        .get(format!("/w/{slug}/rule-feedback-groups/{group_key}"))
        .acting_as(&user)
        .await;
    group.assert_status(200);
    let group_json = group.json();
    assert_eq!(group_json["positive_item_count"], json!(2));
    assert_eq!(group_json["negative_item_count"], json!(0));
    assert_eq!(
        group_json["candidate_links"][0]["rule_id"],
        json!(learned.rule_id.to_string())
    );
    assert_eq!(
        group_json["candidate_provenance_is_as_of_creation_snapshot"],
        json!(true)
    );
    assert_eq!(group_json["item_references"].as_array().map(Vec::len), Some(2));

    let feedback = app
        .get(format!("/w/{slug}/ingestion/items/{first_a}/feedback"))
        .acting_as(&user)
        .await;
    feedback.assert_status(200);
    assert_eq!(
        feedback.json()["events"][0]["financial_account_id"],
        json!(bank_a.to_string())
    );

    let rule_detail = app
        .get(format!("/w/{slug}/rules/{}", learned.rule_id))
        .acting_as(&user)
        .await;
    rule_detail.assert_status(200);
    assert_eq!(
        rule_detail.json()["feedback_provenance"][0]["financial_account_id"],
        json!(bank_a.to_string())
    );
    Ok(())
}

#[laravel::test]
async fn feedback_group_readback_returns_latest_hundred_items_in_recency_order(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-group-latest-hundred";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let first_item = create_item(ws, user_id, "latest-hundred-seed").await?;
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {ws} AND id = {first_item}")
            .scalar()
            .await?
            .expect("seed item envelope");
    db::query!(
        "INSERT INTO ingestion_items (
             id, workspace_id, envelope_id, row_index, external_line_id, transaction_date,
             description, description_normalized, reference, reference_normalized, strong_reference,
             amount, currency_code, direction, payee_name, payee_normalized, confidence,
             extraction_id, page, bbox, dedupe_hash, duplicate_metadata, raw_payload,
             ingestion_state, review_state, commit_state, version, created_by, correlation_id
         )
         SELECT gen_random_uuid(), workspace_id, envelope_id, series.row_index,
                'latest-hundred-' || series.row_index, transaction_date,
                description, description_normalized, reference, reference_normalized,
                strong_reference || '-' || series.row_index,
                amount, currency_code, direction, payee_name, payee_normalized, confidence,
                extraction_id, page, bbox, dedupe_hash, duplicate_metadata, raw_payload,
                ingestion_state, review_state, commit_state, version, created_by, gen_random_uuid()
         FROM ingestion_items source
         CROSS JOIN generate_series(1, 104) AS series(row_index)
         WHERE workspace_id = {ws} AND id = {first_item}"
    )
    .insert()
    .await?;

    let group_key = "a".repeat(64);
    let target_hash = "b".repeat(64);
    let new_value = json!({"account_id": str::uuid().to_string()});
    let empty_value = json!({});
    db::query!(
        "INSERT INTO rule_feedback_events (
             id, workspace_id, ingestion_item_id, feedback_kind, polarity, action_family,
             pattern_description_normalized, direction, currency_code, target_kind, financial_account_id,
             prior_value, new_value, prior_source_type, prior_source, feedback_group_key,
             target_value_sha256, reason, actor_type, actor_user_id, correlation_id, feedback_sequence
         )
         SELECT gen_random_uuid(), workspace_id, id, 'manual_correction', 'positive', 'assign_category',
                description_normalized, direction, currency_code, 'ledger_transaction_candidate', NULL,
                {empty_value}, {new_value}, 'none', {empty_value}, {group_key},
                {target_hash}, NULL, 'user', {user_id}, gen_random_uuid(), 1000 + row_index
         FROM ingestion_items
         WHERE workspace_id = {ws} AND envelope_id = {envelope_id}"
    )
    .insert()
    .await?;

    let response = app
        .get(format!("/w/{slug}/rule-feedback-groups/{group_key}"))
        .acting_as(&user)
        .await;
    response.assert_status(200);
    let body = response.json();
    assert_eq!(body["positive_item_count"], json!(105));
    assert_eq!(body["latest_states"].as_array().map(Vec::len), Some(100));
    assert_eq!(body["item_references"].as_array().map(Vec::len), Some(100));
    assert_eq!(body["item_references"][0]["row_index"], json!(104));
    assert_eq!(body["item_references"][99]["row_index"], json!(5));
    assert!(
        body["item_references"]
            .as_array()
            .expect("item references")
            .iter()
            .all(|item| item["row_index"] != json!(0)),
        "oldest UUID-first items must not crowd out latest feedback"
    );
    let latest_ids = body["latest_states"]
        .as_array()
        .expect("latest states")
        .iter()
        .map(|state| state["ingestion_item_id"].clone())
        .collect::<Vec<_>>();
    let reference_ids = body["item_references"]
        .as_array()
        .expect("item references")
        .iter()
        .map(|item| item["id"].clone())
        .collect::<Vec<_>>();
    assert_eq!(latest_ids, reference_ids);
    Ok(())
}

#[laravel::test]
async fn feedback_authorization_matrix_matches_viewer_bookkeeper_and_accountant_capabilities(
    app: Application,
) -> laravel::Result<()> {
    let slug = "feedback-role-matrix";
    let (ws, owner) = workspace(&app, slug).await;
    let owner_id = owner.id as i64;
    let item_id = create_item(ws, owner_id, "role-item").await?;
    let account_id = expense_account_id(ws).await?;
    let viewer = create_user("feedback-role-viewer@example.com").await;
    let bookkeeper = create_user("feedback-role-bookkeeper@example.com").await;
    let accountant = create_user("feedback-role-accountant@example.com").await;
    add_workspace_member(ws, &viewer, "viewer").await?;
    add_workspace_member(ws, &bookkeeper, "bookkeeper").await?;
    add_workspace_member(ws, &accountant, "accountant").await?;

    let viewer_correction = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&viewer)
        .json(json!({
            "action_family": "assign_category",
            "target_account_id": account_id,
            "idempotency_key": "viewer-correction",
        }))
        .await;
    viewer_correction.assert_status(403);

    let bookkeeper_correction = app
        .post(format!("/w/{slug}/ingestion/items/{item_id}/manual-correction"))
        .acting_as(&bookkeeper)
        .json(json!({
            "action_family": "assign_category",
            "target_account_id": account_id,
            "idempotency_key": "bookkeeper-correction",
        }))
        .await;
    bookkeeper_correction.assert_status(200);

    let viewer_history = app
        .get(format!("/w/{slug}/ingestion/items/{item_id}/feedback"))
        .acting_as(&viewer)
        .await;
    viewer_history.assert_status(200);
    assert_eq!(viewer_history.json()["events"].as_array().map(Vec::len), Some(1));

    let proposal_item = create_item(ws, owner_id, "role-proposal-item").await?;
    let submitted = create_manual_submitted(
        ws,
        owner_id,
        "role-proposal",
        vec![category_effect(proposal_item, account_id)],
    )
    .await?;
    let bookkeeper_reject = app
        .post(format!("/w/{slug}/proposals/{}/reject", submitted.proposal_id))
        .acting_as(&bookkeeper)
        .json(json!({"idempotency_key": "bookkeeper-reject"}))
        .await;
    bookkeeper_reject.assert_status(403);
    let accountant_reject = app
        .post(format!("/w/{slug}/proposals/{}/reject", submitted.proposal_id))
        .acting_as(&accountant)
        .json(json!({"idempotency_key": "accountant-reject"}))
        .await;
    accountant_reject.assert_status(200);
    assert_eq!(accountant_reject.json()["outcome"]["status"], json!("rejected"));
    Ok(())
}

async fn external_admin_execute(sql: String) -> laravel::Result<()> {
    use laravel::db::sqlx::{AssertSqlSafe, Connection as _, Executor as _};

    let base_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1/laravel".into());
    let (prefix, _) = base_url
        .rsplit_once('/')
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL does not name a database"))?;
    let admin_url = format!("{prefix}/postgres");
    let mut connection = db::sqlx::postgres::PgConnection::connect(&admin_url).await?;
    connection.execute(db::sqlx::raw_sql(AssertSqlSafe(sql))).await?;
    Ok(())
}

fn external_database_url(database: &str) -> laravel::Result<String> {
    let base_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1/laravel".into());
    let (prefix, _) = base_url
        .rsplit_once('/')
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL does not name a database"))?;
    Ok(format!("{prefix}/{database}"))
}

async fn external_feedback_app() -> laravel::Result<(Application, String)> {
    let database = format!("feedback_external_{}", str::uuid().simple());
    external_admin_execute(format!("CREATE DATABASE {database}")).await?;
    let url = external_database_url(&database)?;
    let app = app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DATABASE_URL", url.clone()), ("ADMIN_DATABASE_URL", url)])
        .create();
    app.command("migrate").await.assert_successful();
    Ok((app, database))
}

async fn cleanup_external_feedback_database(database: String) -> laravel::Result<()> {
    external_admin_execute(format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)")).await
}

async fn external_feedback_fixture(app: &Application, slug: &str) -> laravel::Result<(String, Uuid, User, Uuid, Uuid)> {
    let fixture_app = app.clone();
    let slug = format!("{slug}-{}", str::uuid().simple());
    app.scope(async move || {
        let (ws, user) = workspace(&fixture_app, &slug).await;
        let user_id = user.id as i64;
        let item_id = create_item(ws, user_id, "external-not-this-item").await?;
        let account_id = expense_account_id(ws).await?;
        normalize_envelope_for_item(ws, user_id, item_id).await?;
        manual_correct(ws, user_id, item_id, account_id, "external-fixture-assignment").await?;
        Ok((slug, ws, user, item_id, account_id))
    })
    .await
}

struct ActivePayloadRaceFixture {
    workspace_id: Uuid,
    user: User,
    original_item_id: Uuid,
    revised_item_id: Uuid,
    correction_account_id: Uuid,
    proposal_id: Uuid,
    revised_payload_version_id: Uuid,
    revised_payload_sha256: String,
    revised_base_state_sha256: String,
}

async fn external_active_payload_race_fixture(
    app: &Application,
    slug: &str,
) -> laravel::Result<ActivePayloadRaceFixture> {
    let fixture_app = app.clone();
    let slug = format!("{slug}-{}", str::uuid().simple());
    app.scope(async move || {
        let (ws, user) = workspace(&fixture_app, &slug).await;
        let user_id = user.id as i64;
        let original_item_id = create_item(ws, user_id, "active-race-original").await?;
        let revised_item_id = create_item(ws, user_id, "active-race-revised").await?;
        normalize_envelope_for_item(ws, user_id, original_item_id).await?;
        normalize_envelope_for_item(ws, user_id, revised_item_id).await?;
        let proposal_account_id = expense_account_id(ws).await?;
        let correction_account_id = custom_account_id(ws, "59996", "Active Race Correction Expense").await?;
        let draft = create_manual_draft(
            ws,
            user_id,
            "active-race-draft",
            vec![category_effect(original_item_id, proposal_account_id)],
        )
        .await?;
        let original_payload_version_id = draft.payload_version_id;
        let original_payload_sha256 = draft.payload_sha256.clone();
        let original_base_state_sha256 = draft.base_state_sha256.clone();
        let revised = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            ProposalService::revise_draft(
                ReviseProposalInput {
                    workspace_id: ws,
                    proposal_id: draft.proposal_id,
                    idempotency_key: "active-race-revision".into(),
                    effects: vec![category_effect(revised_item_id, proposal_account_id)],
                },
                actor(user_id),
            )
            .await
        })
        .await?;
        let proposal_id = draft.proposal_id;
        let revised_payload_version_id = revised.payload_version_id;
        db::query!(
            "UPDATE proposals
             SET active_payload_version_id = {original_payload_version_id},
                 active_payload_sha256 = {original_payload_sha256},
                 base_state_sha256 = {original_base_state_sha256}, updated_at = now()
             WHERE workspace_id = {ws} AND id = {proposal_id}"
        )
        .update()
        .await?;
        Ok(ActivePayloadRaceFixture {
            workspace_id: ws,
            user,
            original_item_id,
            revised_item_id,
            correction_account_id,
            proposal_id,
            revised_payload_version_id,
            revised_payload_sha256: revised.payload_sha256,
            revised_base_state_sha256: revised.base_state_sha256,
        })
    })
    .await
}

async fn wait_for_feedback_lock_wait(app: &Application, query_fragment: &str) -> laravel::Result<()> {
    let query_fragment = query_fragment.to_string();
    app.scope(async move || {
        let conn = db::default_connection()?.outside_transaction();
        for _ in 0..2000 {
            let needle = query_fragment.clone();
            let waiting: bool = db::query!(
                conn.clone(),
                "SELECT EXISTS(
                     SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database()
                       AND wait_event_type = 'Lock'
                       AND position({needle} in query) > 0
                 )"
            )
            .scalar()
            .await?
            .unwrap_or(false);
            if waiting {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Err(laravel::Error::msg("timed out waiting for feedback lock wait"))
    })
    .await
}

#[laravel::test]
async fn two_connection_not_this_waits_for_assignment_advisory_before_item_lock(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_feedback_app().await?;
    let (slug, ws, user, item_id, account_id) =
        external_feedback_fixture(&external_app, "feedback-lock-advisory").await?;
    let lock_key = format!("proposal-staging-assignment:{ws}:{item_id}");
    let (advisory_tx, advisory_rx) = tokio::sync::oneshot::channel::<()>();
    let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();

    let holder_app = external_app.clone();
    let holder = tokio::spawn(async move {
        holder_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(tx, "SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
                        .statement()
                        .await?;
                    let _ = advisory_tx.send(());
                    let _ = finish_rx.await;
                    db::query!(
                        tx,
                        "SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });

    advisory_rx
        .await
        .map_err(|_| laravel::Error::msg("advisory holder signal missing"))?;
    let request_app = external_app.clone();
    let feedback = tokio::spawn(async move {
        let app_for_request = request_app.clone();
        request_app
            .scope(async move || {
                app_for_request
                    .post(format!("/w/{slug}/ingestion/items/{item_id}/not-this"))
                    .acting_as(&user)
                    .json(json!({
                        "action_family": "assign_category",
                        "target_account_id": account_id,
                        "idempotency_key": "external-not-this-advisory",
                    }))
                    .await
            })
            .await
    });
    wait_for_feedback_lock_wait(&external_app, "pg_advisory_xact_lock").await?;
    let _ = finish_tx.send(());
    let response = feedback.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
    holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;
    response.assert_status(200);
    cleanup_external_feedback_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn two_connection_application_advisory_order_serializes_inverse_item_first_contention(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_feedback_app().await?;
    let (slug, ws, user, item_id, account_id) =
        external_feedback_fixture(&external_app, "feedback-lock-inverse").await?;
    let lock_key = format!("proposal-staging-assignment:{ws}:{item_id}");
    let (item_tx, item_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_item_tx, release_item_rx) = tokio::sync::oneshot::channel::<()>();
    let (advisory_tx, advisory_rx) = tokio::sync::oneshot::channel::<()>();

    let item_holder_app = external_app.clone();
    let item_holder = tokio::spawn(async move {
        item_holder_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(
                        tx,
                        "SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    let _ = item_tx.send(());
                    let _ = release_item_rx.await;
                    Ok(())
                })
                .await
            })
            .await
    });
    item_rx
        .await
        .map_err(|_| laravel::Error::msg("item holder signal missing"))?;

    let application_app = external_app.clone();
    let application_shape = tokio::spawn(async move {
        application_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(tx, "SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
                        .statement()
                        .await?;
                    let _ = advisory_tx.send(());
                    db::query!(
                        tx,
                        "SELECT id FROM ingestion_items WHERE workspace_id = {ws} AND id = {item_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });
    advisory_rx
        .await
        .map_err(|_| laravel::Error::msg("application advisory signal missing"))?;

    let request_app = external_app.clone();
    let feedback = tokio::spawn(async move {
        let app_for_request = request_app.clone();
        request_app
            .scope(async move || {
                app_for_request
                    .post(format!("/w/{slug}/ingestion/items/{item_id}/not-this"))
                    .acting_as(&user)
                    .json(json!({
                        "action_family": "assign_category",
                        "target_account_id": account_id,
                        "idempotency_key": "external-not-this-inverse",
                    }))
                    .await
            })
            .await
    });
    wait_for_feedback_lock_wait(&external_app, "pg_advisory_xact_lock").await?;
    let _ = release_item_tx.send(());
    application_shape
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    let response = feedback.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
    item_holder
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    response.assert_status(200);
    cleanup_external_feedback_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn two_connection_manual_correction_rereads_active_payload_after_proposal_lock(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_feedback_app().await?;
    let fixture = external_active_payload_race_fixture(&external_app, "feedback-active-manual").await?;
    let ws = fixture.workspace_id;
    let proposal_id = fixture.proposal_id;
    let revised_payload_version_id = fixture.revised_payload_version_id;
    let revised_payload_sha256 = fixture.revised_payload_sha256.clone();
    let revised_base_state_sha256 = fixture.revised_base_state_sha256.clone();
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let revision_app = external_app.clone();
    let revision_shape = tokio::spawn(async move {
        revision_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(
                        tx,
                        "SELECT * FROM proposals WHERE workspace_id = {ws} AND id = {proposal_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    let _ = locked_tx.send(());
                    let _ = release_rx.await;
                    db::query!(
                        tx,
                        "UPDATE proposals
                         SET active_payload_version_id = {revised_payload_version_id},
                             active_payload_sha256 = {revised_payload_sha256},
                             base_state_sha256 = {revised_base_state_sha256}, updated_at = now()
                         WHERE workspace_id = {ws} AND id = {proposal_id}"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("proposal revision lock signal missing"))?;

    let correction_app = external_app.clone();
    let user_id = fixture.user.id as i64;
    let original_item_id = fixture.original_item_id;
    let correction_account_id = fixture.correction_account_id;
    let correction = tokio::spawn(async move {
        correction_app
            .scope(async move || {
                manual_correct(
                    ws,
                    user_id,
                    original_item_id,
                    correction_account_id,
                    "active-race-correction",
                )
                .await
            })
            .await
    });
    wait_for_feedback_lock_wait(&external_app, "SELECT * FROM proposals").await?;
    let _ = release_tx.send(());

    let outcome = correction
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    revision_shape
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    assert!(outcome.cancelled_proposal_ids.is_empty());
    assert_eq!(outcome.feedback.prior_source_type, "none");
    let status: String = external_app
        .scope(async move || {
            db::query!("SELECT status FROM proposals WHERE workspace_id = {ws} AND id = {proposal_id}")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("proposal status"))
        })
        .await?;
    assert_eq!(status, "draft");
    cleanup_external_feedback_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn two_connection_proposal_rejection_rereads_exact_post_lock_payload(_app: Application) -> laravel::Result<()> {
    let (external_app, external_database) = external_feedback_app().await?;
    let fixture = external_active_payload_race_fixture(&external_app, "feedback-active-reject").await?;
    let ws = fixture.workspace_id;
    let proposal_id = fixture.proposal_id;
    let revised_payload_version_id = fixture.revised_payload_version_id;
    let revised_payload_sha256 = fixture.revised_payload_sha256.clone();
    let revised_base_state_sha256 = fixture.revised_base_state_sha256.clone();
    let submission_nonce = str::uuid();
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let revision_app = external_app.clone();
    let revision_shape = tokio::spawn(async move {
        revision_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(
                        tx,
                        "SELECT * FROM proposals WHERE workspace_id = {ws} AND id = {proposal_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    let _ = locked_tx.send(());
                    let _ = release_rx.await;
                    db::query!(
                        tx,
                        "UPDATE proposals
                         SET status = 'pending_review', active_payload_version_id = {revised_payload_version_id},
                             active_payload_sha256 = {revised_payload_sha256},
                             base_state_sha256 = {revised_base_state_sha256},
                             nonce = {submission_nonce}, expires_at = now() + INTERVAL '30 minutes',
                             submitted_at = now(), updated_at = now()
                         WHERE workspace_id = {ws} AND id = {proposal_id}"
                    )
                    .update()
                    .await?;
                    db::query!(
                        tx,
                        "UPDATE proposal_items
                         SET open_status = 'pending_review', updated_at = now()
                         WHERE workspace_id = {ws} AND proposal_id = {proposal_id}
                           AND payload_version_id = {revised_payload_version_id} AND outcome_status IS NULL"
                    )
                    .update()
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("proposal rejection lock signal missing"))?;

    let rejection_app = external_app.clone();
    let user_id = fixture.user.id as i64;
    let rejection = tokio::spawn(async move {
        rejection_app
            .scope(async move || {
                with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
                    RuleFeedbackService::reject_proposal(
                        RejectProposalInput {
                            workspace_id: ws,
                            proposal_id,
                            reason: Some("active payload rejection race".into()),
                            idempotency_key: "active-race-rejection".into(),
                        },
                        actor(user_id),
                        WorkspaceRole::Owner,
                    )
                    .await
                })
                .await
            })
            .await
    });
    wait_for_feedback_lock_wait(&external_app, "SELECT * FROM proposals").await?;
    let _ = release_tx.send(());

    let outcome = rejection
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    revision_shape
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    let outcome = outcome?;
    assert_eq!(outcome.status, "rejected");
    assert_eq!(outcome.feedback.len(), 1);
    assert_eq!(outcome.feedback[0].ingestion_item_id, fixture.revised_item_id);
    assert_ne!(outcome.feedback[0].ingestion_item_id, fixture.original_item_id);
    cleanup_external_feedback_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn not_this_rejects_revised_away_inactive_proposal_item_references(app: Application) -> laravel::Result<()> {
    let slug = "feedback-not-this-inactive";
    let (ws, user) = workspace(&app, slug).await;
    let user_id = user.id as i64;
    let original_item = create_item(ws, user_id, "not-this-inactive-original").await?;
    let revised_item = create_item(ws, user_id, "not-this-inactive-revised").await?;
    let account_id = expense_account_id(ws).await?;
    normalize_envelope_for_item(ws, user_id, original_item).await?;
    manual_correct(ws, user_id, original_item, account_id, "not-this-inactive-assignment").await?;
    let draft = create_manual_draft(
        ws,
        user_id,
        "not-this-inactive-draft",
        vec![category_effect(original_item, account_id)],
    )
    .await?;
    let inactive_item_id: Uuid = db::query!(
        "SELECT id FROM proposal_items
         WHERE workspace_id = {ws} AND proposal_id = {draft.proposal_id}
         ORDER BY created_at ASC LIMIT 1"
    )
    .scalar()
    .await?
    .expect("inactive proposal item");
    with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(
            ReviseProposalInput {
                workspace_id: ws,
                proposal_id: draft.proposal_id,
                idempotency_key: "not-this-inactive-revise".into(),
                effects: vec![category_effect(revised_item, account_id)],
            },
            actor(user_id),
        )
        .await
    })
    .await?;

    let input = NotThisInput {
        workspace_id: ws,
        ingestion_item_id: original_item,
        action_family: "assign_category".into(),
        target_account_id: Some(account_id),
        target_party_id: None,
        tags: None,
        proposal_item_id: Some(inactive_item_id),
        reason: Some("stale proposal reference".into()),
        idempotency_key: "not-this-inactive-feedback".into(),
    };
    let outcome = with_workspace_context(ws, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleFeedbackService::not_this(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await;
    assert!(
        outcome.is_err(),
        "inactive revised-away proposal items must not be live feedback references"
    );
    Ok(())
}

async fn wait_for_feedback_lock_waiter_count(
    app: &Application,
    query_fragment: &str,
    minimum: i64,
) -> laravel::Result<()> {
    let query_fragment = query_fragment.to_string();
    app.scope(async move || {
        let conn = db::default_connection()?.outside_transaction();
        for _ in 0..400 {
            let needle = query_fragment.clone();
            let waiting: i64 = db::query!(
                conn.clone(),
                "SELECT COUNT(*)::bigint
                 FROM pg_stat_activity
                 WHERE datname = current_database()
                   AND wait_event_type = 'Lock'
                   AND position({needle} in query) > 0"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            if waiting >= minimum {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Err(laravel::Error::msg("timed out waiting for feedback lock waiter count"))
    })
    .await
}

#[laravel::test]
async fn two_connection_not_this_and_real_proposal_application_serialize_without_deadlock(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_feedback_app().await?;
    let fixture_app = external_app.clone();
    let slug = format!("feedback-lock-real-{}", str::uuid().simple());
    let (slug, ws, user, item_id, current_account_id, submitted) = external_app
        .scope(async move || {
            let (ws, user) = workspace(&fixture_app, &slug).await;
            let user_id = user.id as i64;
            let item_id = create_item(ws, user_id, "external-real-application-item").await?;
            normalize_envelope_for_item(ws, user_id, item_id).await?;
            let current_account_id = expense_account_id(ws).await?;
            manual_correct(
                ws,
                user_id,
                item_id,
                current_account_id,
                "external-real-current-assignment",
            )
            .await?;
            let proposal_account_id = custom_account_id(ws, "59995", "External Proposal Expense").await?;
            let submitted = create_manual_submitted(
                ws,
                user_id,
                "external-real-proposal",
                vec![category_effect(item_id, proposal_account_id)],
            )
            .await?;
            Ok::<(String, Uuid, User, Uuid, Uuid, app::proposals::ProposalOperationOutcome), laravel::Error>((
                slug,
                ws,
                user,
                item_id,
                current_account_id,
                submitted,
            ))
        })
        .await?;
    let user_id = user.id as i64;
    let lock_key = format!("proposal-staging-assignment:{ws}:{item_id}");
    let (advisory_tx, advisory_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let holder_app = external_app.clone();
    let holder = tokio::spawn(async move {
        holder_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(tx, "SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
                        .statement()
                        .await?;
                    let _ = advisory_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                })
                .await
            })
            .await
    });
    advisory_rx
        .await
        .map_err(|_| laravel::Error::msg("external advisory signal missing"))?;

    let approval_app = external_app.clone();
    let approval_submitted = submitted.clone();
    let approval = tokio::spawn(async move {
        approval_app
            .scope(async move || approve_submitted(ws, user_id, &approval_submitted, "external-real-approve").await)
            .await
    });

    wait_for_feedback_lock_waiter_count(&external_app, "pg_advisory_xact_lock", 1).await?;
    let request_app = external_app.clone();
    let feedback = tokio::spawn(async move {
        let app_for_request = request_app.clone();
        request_app
            .scope(async move || {
                app_for_request
                    .post(format!("/w/{slug}/ingestion/items/{item_id}/not-this"))
                    .acting_as(&user)
                    .json(json!({
                        "action_family": "assign_category",
                        "target_account_id": current_account_id,
                        "idempotency_key": "external-real-not-this",
                    }))
                    .await
            })
            .await
    });
    wait_for_feedback_lock_waiter_count(&external_app, "pg_advisory_xact_lock", 2).await?;
    let _ = release_tx.send(());

    let approval_outcome = approval
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    assert_eq!(approval_outcome.status, "applied");
    let response = feedback.await.map_err(|error| laravel::Error::msg(error.to_string()))?;
    holder.await.map_err(|error| laravel::Error::msg(error.to_string()))??;
    response.assert_status(422);
    assert!(
        !response.json()["message"]
            .as_str()
            .unwrap_or_default()
            .contains("deadlock"),
        "real application and not-this must serialize rather than deadlock"
    );
    cleanup_external_feedback_database(external_database).await?;
    Ok(())
}
