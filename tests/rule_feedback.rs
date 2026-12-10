use app::business_rules::{
    BusinessRuleService, BusinessRuleStatus, EditBusinessRuleInput, TransitionBusinessRuleInput,
};
use app::ingestion::{
    CommitState, EnvelopeIngestionState, IngestionActor, IngestionService, IngestionTargetKind, ItemDirection,
    NewEnvelope, NewItem, ReviewState, SourceChannel,
};
use app::models::{User, WorkspaceRole};
use app::proposals::{
    ApprovalRequestInput, NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalService,
    SubmitProposalInput,
};
use app::rule_feedback::{ManualCorrectionInput, NotThisInput, RuleFeedbackService};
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
    assert_eq!(commit_state.as_deref(), Some("not_ready"));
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
