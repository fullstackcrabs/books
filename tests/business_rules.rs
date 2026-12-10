use laravel::testing::prelude::*;

use std::str::FromStr;
use std::time::Duration;

use app::business_rules::{
    BusinessRuleService, BusinessRuleStatus, EditBusinessRuleInput, NewBusinessRuleInput, NewRuleSimulationInput,
    SimulationFreshness, TransitionBusinessRuleInput, simulation_snapshot_hash,
};
use app::ingestion::{
    ActorType, IngestionActor, IngestionService, IngestionTargetKind, ItemDirection, NewEnvelope, NewItem,
    SourceChannel,
};
use app::models::WorkspaceRole;
use app::proposals::AgentProvenance;
use app::rules::{RuleOrigin, RuleVersion};
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};

async fn setup_workspace(slug: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Rules Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");
    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Rules Test Co', {slug}, 'PHP', 'Asia/Manila', {user_id})"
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
    app::accounting::apply_coa_preset(ws_id, "PHP", app::accounting::CoaPreset::PhilippinesSmb).await?;
    Ok((ws_id, user_id))
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
}

fn agent_actor() -> IngestionActor {
    IngestionActor {
        actor_type: ActorType::Agent,
        user_id: None,
        correlation_id: str::uuid(),
    }
}

fn agent() -> AgentProvenance {
    AgentProvenance {
        agent_name: "rules-agent".into(),
        agent_version: "1.0".into(),
        model_version: Some("test-model".into()),
        invocation_id: Some(str::uuid()),
    }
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

async fn financial_account_id(workspace_id: Uuid, key: &str) -> laravel::Result<Uuid> {
    let account_id = custom_account_id(workspace_id, &format!("5{}", key.len()), "Simulation bank").await?;
    let id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, institution_name, account_kind, currency_code)
         VALUES ({id}, {workspace_id}, {account_id}, 'Simulation bank', 'Test Bank', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn party_id(workspace_id: Uuid, name: &str, is_active: bool) -> laravel::Result<Uuid> {
    let id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type, is_active)
         VALUES ({id}, {workspace_id}, {name}, 'vendor', {is_active})"
    )
    .insert()
    .await?;
    Ok(id)
}

async fn create_item(workspace_id: Uuid, user_id: i64, key: &str) -> laravel::Result<Uuid> {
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
                strong_reference: Some(format!("bank-{key}")),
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

fn category_ast(account_id: Uuid) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    })
}

fn party_ast(party_id: Uuid) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "assign_party", "target_party_id": party_id}],
    })
}

fn nonmatching_tag_ast(tag: &str) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "inflow"}]},
        "actions": [{"family": "add_tag", "tags": [tag]}],
    })
}

fn create_input(workspace_id: Uuid, user_id: i64, key: &str, ast: Value) -> NewBusinessRuleInput {
    NewBusinessRuleInput {
        workspace_id,
        owner_user_id: Some(user_id),
        origin: RuleOrigin::Workspace,
        priority: 0,
        initial_status: BusinessRuleStatus::Draft,
        ast,
        provenance_summary: json!({"source": key}),
        agent_provenance: None,
        idempotency_key: key.into(),
    }
}

async fn create_rule(
    workspace_id: Uuid,
    user_id: i64,
    input: NewBusinessRuleInput,
) -> laravel::Result<app::business_rules::BusinessRuleOutcome> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn transition_rule(
    workspace_id: Uuid,
    user_id: i64,
    rule_id: Uuid,
    target: BusinessRuleStatus,
    key: &str,
) -> laravel::Result<app::business_rules::BusinessRuleOutcome> {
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
    .await
}

async fn simulate(
    workspace_id: Uuid,
    user_id: i64,
    input: NewRuleSimulationInput,
) -> laravel::Result<app::business_rules::RuleSimulationOutcome> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
}

async fn simulation_freshness(
    workspace_id: Uuid,
    user_id: i64,
    simulation_id: Uuid,
) -> laravel::Result<SimulationFreshness> {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulation_freshness(workspace_id, simulation_id).await
    })
    .await
}

async fn approve_and_enable(workspace_id: Uuid, user_id: i64, rule_id: Uuid, key: &str) -> laravel::Result<()> {
    transition_rule(
        workspace_id,
        user_id,
        rule_id,
        BusinessRuleStatus::PendingApproval,
        &format!("{key}-submit"),
    )
    .await?;
    transition_rule(
        workspace_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Approved,
        &format!("{key}-approve"),
    )
    .await?;
    transition_rule(
        workspace_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Enabled,
        &format!("{key}-enable"),
    )
    .await?;
    Ok(())
}

#[test]
fn lifecycle_matrix_is_exact() {
    let valid = [
        (BusinessRuleStatus::Learned, BusinessRuleStatus::Suggested),
        (BusinessRuleStatus::Learned, BusinessRuleStatus::Rejected),
        (BusinessRuleStatus::Suggested, BusinessRuleStatus::Draft),
        (BusinessRuleStatus::Suggested, BusinessRuleStatus::Rejected),
        (BusinessRuleStatus::Draft, BusinessRuleStatus::PendingApproval),
        (BusinessRuleStatus::Draft, BusinessRuleStatus::Rejected),
        (BusinessRuleStatus::PendingApproval, BusinessRuleStatus::Approved),
        (BusinessRuleStatus::PendingApproval, BusinessRuleStatus::Rejected),
        (BusinessRuleStatus::Approved, BusinessRuleStatus::Enabled),
        (BusinessRuleStatus::Approved, BusinessRuleStatus::Disabled),
        (BusinessRuleStatus::Enabled, BusinessRuleStatus::Disabled),
        (BusinessRuleStatus::Enabled, BusinessRuleStatus::Superseded),
        (BusinessRuleStatus::Disabled, BusinessRuleStatus::Enabled),
        (BusinessRuleStatus::Disabled, BusinessRuleStatus::Superseded),
        (BusinessRuleStatus::Rejected, BusinessRuleStatus::Draft),
    ];
    let statuses = [
        BusinessRuleStatus::Learned,
        BusinessRuleStatus::Suggested,
        BusinessRuleStatus::Draft,
        BusinessRuleStatus::PendingApproval,
        BusinessRuleStatus::Approved,
        BusinessRuleStatus::Enabled,
        BusinessRuleStatus::Disabled,
        BusinessRuleStatus::Rejected,
        BusinessRuleStatus::Superseded,
    ];
    for from in statuses {
        for target in statuses {
            assert_eq!(
                from.can_transition_to(target),
                valid.contains(&(from, target)),
                "{} -> {}",
                from.as_str(),
                target.as_str()
            );
        }
    }
}

#[laravel::test]
async fn lifecycle_versions_replay_edit_and_enablement_are_exact(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-lifecycle").await?;
    let account_id = expense_account_id(ws_id).await?;
    let input = create_input(ws_id, user_id, "create-rule", category_ast(account_id));
    let expected_hash = RuleVersion::from_json(&input.ast, RuleOrigin::Workspace, 0)
        .unwrap()
        .canonical_sha256()
        .to_owned();
    let outsider_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Rules Outsider', 'rules-outsider@example.com', 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("outsider user id");
    let invalid_owner = NewBusinessRuleInput {
        owner_user_id: Some(outsider_id),
        idempotency_key: "invalid-owner".into(),
        ..input.clone()
    };
    let invalid_owner = create_rule(ws_id, user_id, invalid_owner).await;
    assert!(invalid_owner.unwrap_err().to_string().contains("owner_forbidden"));

    let created = create_rule(ws_id, user_id, input.clone()).await?;
    assert_eq!(created.version_number, 1);
    assert_eq!(created.status, "draft");
    assert_eq!(created.canonical_sha256, expected_hash);
    assert!(!created.idempotent_replay);

    let replay = create_rule(ws_id, user_id, input.clone()).await?;
    assert_eq!(
        replay,
        app::business_rules::BusinessRuleOutcome {
            idempotent_replay: true,
            ..created.clone()
        }
    );
    let conflict_input = NewBusinessRuleInput { priority: 9, ..input };
    let conflict = create_rule(ws_id, user_id, conflict_input).await;
    assert!(conflict.unwrap_err().to_string().contains("idempotency_conflict"));

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 3,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "edited"}),
        idempotency_key: "edit-rule".into(),
    };
    let edited = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, {
        let input = edit.clone();
        async move |_ctx| BusinessRuleService::edit(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(edited.version_number, 2);
    assert_eq!(edited.status, "draft");
    let edit_replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert!(edit_replay.idempotent_replay);
    assert_eq!(edit_replay.version_id, edited.version_id);

    let submit = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "submit-rule",
    )
    .await?;
    assert_eq!(submit.status, "pending_approval");
    let submit_replay = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "submit-rule",
    )
    .await?;
    assert!(submit_replay.idempotent_replay);
    assert_eq!(submit_replay.version_id, submit.version_id);
    let invalid = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Draft,
        "invalid-back",
    )
    .await;
    assert!(invalid.unwrap_err().to_string().contains("invalid_transition"));

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "approve-rule",
    )
    .await?;
    let enabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "enable-rule",
    )
    .await?;
    assert_eq!(enabled.status, "enabled");
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("rule row");
    assert_eq!(rule.current_enabled_version_id, Some(enabled.version_id));
    assert_eq!(rule.approved_version_id, Some(enabled.version_id));

    let edit_enabled = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 4,
        ast: category_ast(account_id),
        provenance_summary: json!({}),
        idempotency_key: "edit-enabled".into(),
    };
    let revised = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit_enabled, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(revised.version_number, 3);
    assert_eq!(revised.status, "draft");
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("rule row after enabled revision edit");
    assert_eq!(rule.status, "enabled");
    assert_eq!(rule.current_enabled_version_id, Some(enabled.version_id));
    assert_eq!(rule.revision_version_id, Some(revised.version_id));
    assert_eq!(rule.revision_status.as_deref(), Some("draft"));

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "submit-revision",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "approve-revision",
    )
    .await?;
    let revision_enabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "enable-revision",
    )
    .await?;
    assert_eq!(revision_enabled.version_id, revised.version_id);
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("rule row after revision activation");
    assert_eq!(rule.status, "enabled");
    assert_eq!(rule.current_enabled_version_id, Some(revised.version_id));
    assert_eq!(rule.approved_version_id, Some(revised.version_id));
    assert_eq!(rule.revision_version_id, None);
    assert_eq!(rule.revision_status, None);

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Disabled,
        "disable-rule",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "reenable-rule",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Superseded,
        "supersede-rule",
    )
    .await?;
    let terminal = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "terminal-enable",
    )
    .await;
    assert!(terminal.unwrap_err().to_string().contains("invalid_transition"));
    Ok(())
}

#[laravel::test]
async fn concurrent_enable_has_one_winner(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-enable-race").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "race-create", category_ast(account_id)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "race-submit",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "race-approve",
    )
    .await?;

    let left = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "race-enable-a",
    );
    let right = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "race-enable-b",
    );
    let (left, right) = tokio::join!(left, right);
    assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
    if let Err(error) = left.and(right) {
        assert!(error.to_string().contains("invalid_transition"));
    }
    Ok(())
}

#[laravel::test]
async fn agent_rules_are_inert_until_explicit_human_lifecycle_action(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-agent-inert").await?;
    let account_id = expense_account_id(ws_id).await?;
    let input = NewBusinessRuleInput {
        workspace_id: ws_id,
        owner_user_id: None,
        origin: RuleOrigin::Workspace,
        priority: 0,
        initial_status: BusinessRuleStatus::Learned,
        ast: category_ast(account_id),
        provenance_summary: json!({"correction": "learned"}),
        agent_provenance: Some(agent()),
        idempotency_key: "agent-create".into(),
    };
    let created = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, {
        let input = input.clone();
        async move |_ctx| BusinessRuleService::create(input, agent_actor(), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(created.status, "learned");

    let draft_input = NewBusinessRuleInput {
        initial_status: BusinessRuleStatus::Draft,
        idempotency_key: "agent-create-draft".into(),
        ..input
    };
    let invalid_initial = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(draft_input, agent_actor(), WorkspaceRole::Owner).await
    })
    .await;
    assert!(invalid_initial.unwrap_err().to_string().contains("agent_inert"));

    let agent_transition = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::Suggested,
        reason: None,
        idempotency_key: "agent-transition".into(),
    };
    let agent_transition = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::transition(agent_transition, agent_actor(), WorkspaceRole::Owner).await
    })
    .await;
    assert!(
        agent_transition
            .unwrap_err()
            .to_string()
            .contains("require an explicit user actor")
    );

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Suggested,
        "agent-suggest",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Draft,
        "agent-draft",
    )
    .await?;
    approve_and_enable(ws_id, user_id, created.rule_id, "agent-rule").await?;
    let status: String =
        db::query!("SELECT status FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .scalar()
            .await?
            .expect("status");
    assert_eq!(status, "enabled");
    Ok(())
}

#[laravel::test]
async fn rejected_rules_return_to_draft_only_through_explicit_user_action(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-rejected-draft").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "reject-create", category_ast(account_id)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Rejected,
        "reject-rule",
    )
    .await?;

    let input = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::Draft,
        reason: None,
        idempotency_key: "rejected-draft-viewer".into(),
    };
    let viewer_attempt = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::transition(input, actor(user_id), WorkspaceRole::Viewer).await
    })
    .await;
    assert!(viewer_attempt.unwrap_err().to_string().contains("forbidden"));

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 2,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "rejected-edit"}),
        idempotency_key: "rejected-edit".into(),
    };
    let edited = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(edited.status, "draft");
    assert_eq!(edited.version_number, 2);
    Ok(())
}

#[laravel::test]
async fn immutable_schema_and_direct_sql_defenses_hold(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-immutable").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "immutable-create", category_ast(account_id)),
    )
    .await?;

    let bad_rule_id = str::uuid();
    let bad_correlation_id = str::uuid();
    let bad_insert = db::query!(
        "INSERT INTO business_rules (id, workspace_id, status, rule_origin, priority, creation_actor_type, correlation_id)
         VALUES ({bad_rule_id}, {ws_id}, 'approved', 'workspace', 0, 'user', {bad_correlation_id})"
    )
    .insert()
    .await;
    assert!(bad_insert.is_err());

    let invalid_direct_transition = db::query!(
        "UPDATE business_rules SET status = 'superseded', lifecycle_version = lifecycle_version + 1
         WHERE workspace_id = {ws_id} AND id = {created.rule_id}"
    )
    .update()
    .await;
    assert!(
        invalid_direct_transition
            .unwrap_err()
            .to_string()
            .contains("invalid business rule lifecycle transition")
    );

    let update_version = db::query!(
        "UPDATE business_rule_versions SET canonical_sha256 = repeat('0', 64)
         WHERE workspace_id = {ws_id} AND id = {created.version_id}"
    )
    .update()
    .await;
    assert!(update_version.unwrap_err().to_string().contains("immutable"));
    let delete_version =
        db::query!("DELETE FROM business_rule_versions WHERE workspace_id = {ws_id} AND id = {created.version_id}")
            .update()
            .await;
    assert!(delete_version.unwrap_err().to_string().contains("immutable"));
    let delete_rule = db::query!("DELETE FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
        .update()
        .await;
    assert!(delete_rule.unwrap_err().to_string().contains("never deleted"));
    let mutate_event = db::query!(
        "UPDATE business_rule_events SET metadata = '{{}}'::jsonb WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}"
    )
    .update()
    .await;
    assert!(mutate_event.unwrap_err().to_string().contains("append-only"));
    let mutate_operation = db::query!(
        "UPDATE business_rule_operation_idempotency SET result_json = '{{}}'::jsonb
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}"
    )
    .update()
    .await;
    assert!(mutate_operation.unwrap_err().to_string().contains("immutable"));

    let immutable_tables = [
        "business_rule_versions",
        "business_rule_version_approvals",
        "business_rule_operation_idempotency",
        "business_rule_events",
        "rule_simulations",
        "rule_evaluations",
    ];
    for table in immutable_tables {
        let write_grants: Vec<String> = db::query!(
            "SELECT privilege_type FROM information_schema.role_table_grants
             WHERE grantee = 'app_runtime' AND table_schema = 'public' AND table_name = {table}
               AND privilege_type IN ('UPDATE', 'DELETE')"
        )
        .select_as()
        .await?;
        assert!(
            write_grants.is_empty(),
            "{table} must not grant UPDATE/DELETE to app_runtime"
        );
    }
    Ok(())
}

#[laravel::test]
async fn simulations_materialize_reproducible_snapshots_and_exact_replay(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-simulation").await?;
    let account_id = custom_account_id(ws_id, "6101", "Fuel Expense").await?;
    let party_id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type)
         VALUES ({party_id}, {ws_id}, 'Hilltop Fuel', 'vendor')"
    )
    .insert()
    .await?;
    let item_id = create_item(ws_id, user_id, "simulation-item").await?;
    let bank_account_id: Uuid = db::query!(
        "SELECT id FROM accounts WHERE workspace_id = {ws_id} AND account_type = 'asset'
         ORDER BY account_number LIMIT 1"
    )
    .scalar()
    .await?
    .expect("asset account");
    let financial_account_id = str::uuid();
    db::query!(
        "INSERT INTO financial_accounts (id, workspace_id, account_id, name, institution_name, account_kind, currency_code)
         VALUES ({financial_account_id}, {ws_id}, {bank_account_id}, 'BPI Operating', 'BPI', 'bank', 'PHP')"
    )
    .insert()
    .await?;
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id}")
            .scalar()
            .await?
            .expect("item envelope");
    db::query!(
        "UPDATE ingestion_envelopes
         SET financial_account_id = {financial_account_id}, envelope_version = envelope_version + 1, updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {envelope_id}"
    )
    .update()
    .await?;
    let matching = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "simulation-match-rule", category_ast(account_id)),
    )
    .await?;
    let party_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "simulation-party-rule", party_ast(party_id)),
    )
    .await?;
    let nonmatching = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "simulation-nonmatch-rule", nonmatching_tag_ast("fuel")),
    )
    .await?;
    approve_and_enable(ws_id, user_id, matching.rule_id, "simulation-match-enable").await?;
    approve_and_enable(ws_id, user_id, party_rule.rule_id, "simulation-party-enable").await?;
    approve_and_enable(ws_id, user_id, nonmatching.rule_id, "simulation-nonmatch-enable").await?;

    let input = NewRuleSimulationInput {
        workspace_id: ws_id,
        rule_version_ids: vec![nonmatching.version_id, party_rule.version_id, matching.version_id],
        ingestion_item_ids: vec![item_id],
        expires_in_seconds: 3600,
        idempotency_key: "simulation-one".into(),
    };
    let outcome = simulate(ws_id, user_id, input.clone()).await?;
    assert_eq!(outcome.evaluation_count, 3);
    assert!(!outcome.inert_preview);
    assert!(!outcome.idempotent_replay);

    let simulation: app::models::RuleSimulation =
        db::query!("SELECT * FROM rule_simulations WHERE workspace_id = {ws_id} AND id = {outcome.simulation_id}")
            .select_one_as()
            .await?
            .expect("simulation row");
    assert_eq!(simulation.snapshot_sha256, outcome.snapshot_sha256);
    assert_eq!(
        simulation.snapshot_sha256,
        simulation_snapshot_hash(&simulation.canonical_snapshot_json)
    );
    assert_eq!(simulation.workspace_timezone, "Asia/Manila");
    assert_eq!(simulation.workspace_currency, "PHP");
    assert!(simulation.canonical_snapshot_json.starts_with("{\"evaluator_version\""));
    let account_snapshot = simulation.target_snapshots_json["accounts"]
        .as_array()
        .expect("account snapshots")
        .iter()
        .find(|row| row["account_id"].as_str() == Some(&account_id.to_string()))
        .expect("target account snapshot");
    assert_eq!(account_snapshot["name"].as_str(), Some("Fuel Expense"));
    assert_eq!(account_snapshot["is_active"].as_bool(), Some(true));
    assert_eq!(account_snapshot["is_postable"].as_bool(), Some(true));
    let party_snapshot = simulation.target_snapshots_json["parties"]
        .as_array()
        .expect("party snapshots")
        .iter()
        .find(|row| row["party_id"].as_str() == Some(party_id.to_string().as_str()))
        .expect("target party snapshot");
    assert_eq!(party_snapshot["name"].as_str(), Some("Hilltop Fuel"));
    assert_eq!(party_snapshot["is_active"].as_bool(), Some(true));
    let financial_snapshot = simulation.target_snapshots_json["financial_accounts"]
        .as_array()
        .expect("financial account snapshots")
        .iter()
        .find(|row| row["financial_account_id"].as_str() == Some(financial_account_id.to_string().as_str()))
        .expect("financial account snapshot");
    assert_eq!(financial_snapshot["name"].as_str(), Some("BPI Operating"));
    assert_eq!(financial_snapshot["is_active"].as_bool(), Some(true));
    assert_eq!(
        financial_snapshot["account_id"].as_str(),
        Some(bank_account_id.to_string().as_str())
    );
    assert!(
        simulation.target_snapshots_json["accounts"]
            .as_array()
            .expect("account snapshots")
            .iter()
            .any(|row| row["account_id"].as_str() == Some(bank_account_id.to_string().as_str()))
    );

    let evaluations: Vec<app::models::RuleEvaluation> = db::query!(
        "SELECT * FROM rule_evaluations
         WHERE workspace_id = {ws_id} AND simulation_id = {outcome.simulation_id}
         ORDER BY rule_version_id"
    )
    .select_as()
    .await?;
    assert_eq!(evaluations.len(), 3);
    let matching_eval = evaluations
        .iter()
        .find(|row| row.rule_version_id == matching.version_id)
        .expect("matching evaluation");
    assert_eq!(matching_eval.outcome, "match");
    assert!(
        matching_eval.output_json["effects"]
            .as_array()
            .expect("effects")
            .iter()
            .any(|effect| effect["action_family"].as_str() == Some("assign_category")
                && effect["target_account_id"].as_str() == Some(&account_id.to_string()))
    );
    let party_eval = evaluations
        .iter()
        .find(|row| row.rule_version_id == party_rule.version_id)
        .expect("party evaluation");
    assert_eq!(party_eval.outcome, "match");
    assert!(
        party_eval.output_json["effects"]
            .as_array()
            .expect("effects")
            .iter()
            .any(|effect| effect["action_family"].as_str() == Some("assign_party")
                && effect["target_party_id"].as_str() == Some(party_id.to_string().as_str()))
    );
    let nonmatching_eval = evaluations
        .iter()
        .find(|row| row.rule_version_id == nonmatching.version_id)
        .expect("nonmatching evaluation");
    assert_eq!(nonmatching_eval.outcome, "no_match");
    assert_eq!(nonmatching_eval.output_json["matched"].as_bool(), Some(false));

    assert_eq!(
        simulation_freshness(ws_id, user_id, outcome.simulation_id).await?,
        SimulationFreshness::Fresh
    );

    let replay_input = NewRuleSimulationInput {
        rule_version_ids: vec![matching.version_id, party_rule.version_id, nonmatching.version_id],
        ..input.clone()
    };
    let replay = simulate(ws_id, user_id, replay_input).await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.simulation_id, outcome.simulation_id);
    assert_eq!(replay.snapshot_sha256, outcome.snapshot_sha256);

    let conflict_input = NewRuleSimulationInput {
        expires_in_seconds: 3601,
        ..input.clone()
    };
    let conflict = simulate(ws_id, user_id, conflict_input).await;
    assert!(conflict.unwrap_err().to_string().contains("idempotency_conflict"));

    let same_snapshot_input = NewRuleSimulationInput {
        idempotency_key: "simulation-two".into(),
        ..input
    };
    let same_snapshot = simulate(ws_id, user_id, same_snapshot_input).await?;
    assert_eq!(same_snapshot.snapshot_sha256, outcome.snapshot_sha256);

    let viewer_input = NewRuleSimulationInput {
        workspace_id: ws_id,
        rule_version_ids: vec![matching.version_id],
        ingestion_item_ids: vec![item_id],
        expires_in_seconds: 3600,
        idempotency_key: "simulation-viewer".into(),
    };
    let viewer = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::simulate(viewer_input, actor(user_id), WorkspaceRole::Viewer).await
    })
    .await;
    assert!(viewer.unwrap_err().to_string().contains("forbidden"));

    db::query!(
        "UPDATE accounts SET name = 'Fuel Expense Changed', updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {account_id}"
    )
    .update()
    .await?;
    assert_eq!(
        simulation_freshness(ws_id, user_id, outcome.simulation_id).await?,
        SimulationFreshness::Stale
    );
    Ok(())
}

#[laravel::test]
async fn simulation_conflicts_immutability_and_cross_workspace_denial_are_exact(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-simulation-conflict").await?;
    let left_account = custom_account_id(ws_id, "6102", "Left Expense").await?;
    let right_account = custom_account_id(ws_id, "6103", "Right Expense").await?;
    let item_id = create_item(ws_id, user_id, "conflict-item").await?;
    let left = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "conflict-left", category_ast(left_account)),
    )
    .await?;
    let right = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "conflict-right", category_ast(right_account)),
    )
    .await?;
    approve_and_enable(ws_id, user_id, left.rule_id, "conflict-left-enable").await?;
    approve_and_enable(ws_id, user_id, right.rule_id, "conflict-right-enable").await?;
    let outcome = simulate(
        ws_id,
        user_id,
        NewRuleSimulationInput {
            workspace_id: ws_id,
            rule_version_ids: vec![left.version_id, right.version_id],
            ingestion_item_ids: vec![item_id],
            expires_in_seconds: 3600,
            idempotency_key: "conflict-simulation".into(),
        },
    )
    .await?;
    assert_eq!(outcome.evaluation_count, 2);
    assert!(!outcome.inert_preview);

    let evaluations: Vec<app::models::RuleEvaluation> = db::query!(
        "SELECT * FROM rule_evaluations
         WHERE workspace_id = {ws_id} AND simulation_id = {outcome.simulation_id}"
    )
    .select_as()
    .await?;
    assert_eq!(evaluations.len(), 2);
    for evaluation in &evaluations {
        assert_eq!(evaluation.outcome, "conflict");
        assert!(
            evaluation.output_json["conflicts"]
                .as_array()
                .expect("conflicts")
                .iter()
                .any(|conflict| conflict["action_family"].as_str() == Some("assign_category"))
        );
        assert!(
            !evaluation.output_json["effects"]
                .as_array()
                .expect("effects")
                .iter()
                .any(|effect| effect["action_family"].as_str() == Some("assign_category")),
            "conflicting category assignment must not produce an assignment effect"
        );
    }

    let mutate_simulation = db::query!(
        "UPDATE rule_simulations SET snapshot_sha256 = repeat('0', 64)
         WHERE workspace_id = {ws_id} AND id = {outcome.simulation_id}"
    )
    .update()
    .await;
    assert!(mutate_simulation.unwrap_err().to_string().contains("immutable"));
    let mutate_evaluation = db::query!(
        "UPDATE rule_evaluations SET outcome = 'match'
         WHERE workspace_id = {ws_id} AND simulation_id = {outcome.simulation_id}"
    )
    .update()
    .await;
    assert!(mutate_evaluation.unwrap_err().to_string().contains("immutable"));

    let (other_ws, other_user) = setup_workspace("rules-simulation-other").await?;
    let cross = simulate(
        other_ws,
        other_user,
        NewRuleSimulationInput {
            workspace_id: other_ws,
            rule_version_ids: vec![left.version_id],
            ingestion_item_ids: vec![item_id],
            expires_in_seconds: 3600,
            idempotency_key: "cross-simulation".into(),
        },
    )
    .await;
    assert!(cross.unwrap_err().to_string().contains("not found"));
    Ok(())
}

#[laravel::test]
async fn simulation_input_limits_item_staleness_and_expiry_are_explicit(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-simulation-expiry").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "expiry-item").await?;
    let rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "expiry-rule", category_ast(account_id)),
    )
    .await?;
    let base = NewRuleSimulationInput {
        workspace_id: ws_id,
        rule_version_ids: vec![rule.version_id],
        ingestion_item_ids: vec![item_id],
        expires_in_seconds: 1,
        idempotency_key: "expiry-simulation".into(),
    };
    for (index, invalid) in [
        NewRuleSimulationInput {
            rule_version_ids: vec![],
            idempotency_key: "invalid-empty-rules".into(),
            ..base.clone()
        },
        NewRuleSimulationInput {
            ingestion_item_ids: vec![],
            idempotency_key: "invalid-empty-items".into(),
            ..base.clone()
        },
        NewRuleSimulationInput {
            rule_version_ids: vec![rule.version_id, rule.version_id],
            idempotency_key: "invalid-duplicate-rules".into(),
            ..base.clone()
        },
        NewRuleSimulationInput {
            expires_in_seconds: 0,
            idempotency_key: "invalid-zero-expiry".into(),
            ..base.clone()
        },
    ]
    .into_iter()
    .enumerate()
    {
        let result = simulate(ws_id, user_id, invalid).await;
        assert!(result.is_err(), "invalid simulation input {index} must fail");
    }

    let outcome = simulate(ws_id, user_id, base).await?;
    assert_eq!(
        simulation_freshness(ws_id, user_id, outcome.simulation_id).await?,
        SimulationFreshness::Fresh
    );
    db::query!(
        "UPDATE ingestion_items SET description_normalized = 'changed', version = version + 1, updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {item_id}"
    )
    .update()
    .await?;
    assert_eq!(
        simulation_freshness(ws_id, user_id, outcome.simulation_id).await?,
        SimulationFreshness::Stale
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        simulation_freshness(ws_id, user_id, outcome.simulation_id).await?,
        SimulationFreshness::Expired
    );
    Ok(())
}

#[laravel::test]
async fn lifecycle_authorization_matrix_is_enforced(_app: Application) -> laravel::Result<()> {
    let (ws_id, owner_id) = setup_workspace("rules-authz").await?;
    let bookkeeper_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Rules Bookkeeper', 'rules-bookkeeper@example.com', 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("bookkeeper user id");
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {bookkeeper_id}, 'bookkeeper')"
    )
    .insert()
    .await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        owner_id,
        create_input(ws_id, owner_id, "authz-create", category_ast(account_id)),
    )
    .await?;

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 1,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "bookkeeper-edit"}),
        idempotency_key: "authz-edit".into(),
    };
    let edited = with_workspace_context(
        ws_id,
        Some(bookkeeper_id),
        WorkspaceRole::Bookkeeper,
        async move |_ctx| BusinessRuleService::edit(edit, actor(bookkeeper_id), WorkspaceRole::Bookkeeper).await,
    )
    .await?;
    assert_eq!(edited.version_number, 2);

    let submit_input = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::PendingApproval,
        reason: None,
        idempotency_key: "authz-submit-bookkeeper".into(),
    };
    let submit_attempt = with_workspace_context(
        ws_id,
        Some(bookkeeper_id),
        WorkspaceRole::Bookkeeper,
        async move |_ctx| {
            BusinessRuleService::transition(submit_input, actor(bookkeeper_id), WorkspaceRole::Bookkeeper).await
        },
    )
    .await;
    assert!(submit_attempt.unwrap_err().to_string().contains("forbidden"));

    transition_rule(
        ws_id,
        owner_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "authz-submit-owner",
    )
    .await?;
    let approve_input = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::Approved,
        reason: None,
        idempotency_key: "authz-approve-bookkeeper".into(),
    };
    let approve_attempt = with_workspace_context(
        ws_id,
        Some(bookkeeper_id),
        WorkspaceRole::Bookkeeper,
        async move |_ctx| {
            BusinessRuleService::transition(approve_input, actor(bookkeeper_id), WorkspaceRole::Bookkeeper).await
        },
    )
    .await;
    assert!(approve_attempt.unwrap_err().to_string().contains("forbidden"));

    transition_rule(
        ws_id,
        owner_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "authz-approve-owner",
    )
    .await?;
    let enable_input = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::Enabled,
        reason: None,
        idempotency_key: "authz-enable-bookkeeper".into(),
    };
    let enable_attempt = with_workspace_context(
        ws_id,
        Some(bookkeeper_id),
        WorkspaceRole::Bookkeeper,
        async move |_ctx| {
            BusinessRuleService::transition(enable_input, actor(bookkeeper_id), WorkspaceRole::Bookkeeper).await
        },
    )
    .await;
    assert!(enable_attempt.unwrap_err().to_string().contains("forbidden"));

    transition_rule(
        ws_id,
        owner_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "authz-enable-owner",
    )
    .await?;
    Ok(())
}

#[laravel::test]
async fn enabled_and_disabled_rules_can_be_revised_reapproved_and_activated(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-revision").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "revision-create", category_ast(account_id)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "revision-submit-v1",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "revision-approve-v1",
    )
    .await?;
    let enabled_v1 = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "revision-enable-v1",
    )
    .await?;

    let edit_enabled = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 7,
        ast: category_ast(account_id),
        provenance_summary: json!({"revision": "enabled"}),
        idempotency_key: "revision-edit-enabled".into(),
    };
    let revision_v2 = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit_enabled, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(revision_v2.version_number, 2);
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("enabled rule revision row");
    assert_eq!(rule.status, "enabled");
    assert_eq!(rule.current_enabled_version_id, Some(enabled_v1.version_id));
    assert_eq!(rule.revision_version_id, Some(revision_v2.version_id));
    assert_eq!(rule.revision_status.as_deref(), Some("draft"));

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "revision-submit-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "revision-approve-v2",
    )
    .await?;
    let enabled_v2 = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "revision-enable-v2",
    )
    .await?;
    assert_eq!(enabled_v2.version_id, revision_v2.version_id);
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("activated revision row");
    assert_eq!(rule.current_enabled_version_id, Some(revision_v2.version_id));
    assert_eq!(rule.approved_version_id, Some(revision_v2.version_id));
    assert_eq!(rule.revision_version_id, None);
    let matching_activation_approval_metadata: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rules br
         INNER JOIN business_rule_version_approvals ap
           ON ap.workspace_id = br.workspace_id
          AND ap.rule_id = br.id
          AND ap.rule_version_id = br.approved_version_id
          AND ap.approved_by = br.approved_by
          AND ap.approved_at = br.approved_at
         WHERE br.workspace_id = {ws_id} AND br.id = {created.rule_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(matching_activation_approval_metadata, 1);

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Disabled,
        "revision-disable-v2",
    )
    .await?;
    let edit_disabled = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 8,
        ast: category_ast(account_id),
        provenance_summary: json!({"revision": "disabled"}),
        idempotency_key: "revision-edit-disabled".into(),
    };
    let revision_v3 = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit_disabled, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(revision_v3.version_number, 3);
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("disabled rule revision row");
    assert_eq!(rule.status, "disabled");
    assert_eq!(rule.revision_version_id, Some(revision_v3.version_id));

    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "revision-submit-v3",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "revision-approve-v3",
    )
    .await?;
    let enabled_v3 = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "revision-enable-v3",
    )
    .await?;
    assert_eq!(enabled_v3.version_id, revision_v3.version_id);

    let version_count: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_versions WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let approval_count: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_version_approvals WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(version_count, 3);
    assert_eq!(approval_count, 3);
    let canonical_versions: Vec<String> = db::query!(
        "SELECT canonical_sha256 FROM business_rule_versions
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
         ORDER BY version_number"
    )
    .select_as()
    .await?;
    assert_eq!(canonical_versions.len(), 3);
    Ok(())
}

#[laravel::test]
async fn lifecycle_exact_replay_precedes_capability_and_actor_revalidation(_app: Application) -> laravel::Result<()> {
    let (ws_id, owner_id) = setup_workspace("rules-replay-order").await?;
    let viewer_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Rules Viewer', 'rules-replay-viewer@example.com', 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("viewer user id");
    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {viewer_id}, 'viewer')"
    )
    .insert()
    .await?;
    let account_id = expense_account_id(ws_id).await?;
    let input = create_input(ws_id, owner_id, "replay-create", category_ast(account_id));
    let created = create_rule(ws_id, owner_id, input.clone()).await?;

    let viewer_create = with_workspace_context(ws_id, Some(viewer_id), WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::create(input, actor(viewer_id), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(viewer_create.idempotent_replay);
    assert_eq!(viewer_create.rule_id, created.rule_id);

    let agent_create_input = create_input(ws_id, owner_id, "replay-create", category_ast(account_id));
    let agent_create = with_workspace_context(ws_id, None, WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::create(agent_create_input, agent_actor(), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(agent_create.idempotent_replay);

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 2,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "replay-edit"}),
        idempotency_key: "replay-edit".into(),
    };
    let edited = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, {
        let edit = edit.clone();
        async move |_ctx| BusinessRuleService::edit(edit, actor(owner_id), WorkspaceRole::Owner).await
    })
    .await?;
    let viewer_edit = with_workspace_context(ws_id, Some(viewer_id), WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(viewer_id), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(viewer_edit.idempotent_replay);
    assert_eq!(viewer_edit.version_id, edited.version_id);

    let submit = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::PendingApproval,
        reason: None,
        idempotency_key: "replay-submit".into(),
    };
    let submitted = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, {
        let submit = submit.clone();
        async move |_ctx| BusinessRuleService::transition(submit, actor(owner_id), WorkspaceRole::Owner).await
    })
    .await?;
    let agent_transition = with_workspace_context(ws_id, None, WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::transition(submit, agent_actor(), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(agent_transition.idempotent_replay);
    assert_eq!(agent_transition.version_id, submitted.version_id);

    let item_id = create_item(ws_id, owner_id, "replay-simulation-item").await?;
    let simulate = NewRuleSimulationInput {
        workspace_id: ws_id,
        rule_version_ids: vec![created.version_id],
        ingestion_item_ids: vec![item_id],
        expires_in_seconds: 60,
        idempotency_key: "replay-simulation".into(),
    };
    let simulated = with_workspace_context(ws_id, Some(owner_id), WorkspaceRole::Owner, {
        let simulate = simulate.clone();
        async move |_ctx| BusinessRuleService::simulate(simulate, actor(owner_id), WorkspaceRole::Owner).await
    })
    .await?;
    let viewer_simulation = with_workspace_context(ws_id, Some(viewer_id), WorkspaceRole::Viewer, async move |_ctx| {
        BusinessRuleService::simulate(simulate, actor(viewer_id), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(viewer_simulation.idempotent_replay);
    assert_eq!(viewer_simulation.simulation_id, simulated.simulation_id);
    Ok(())
}

#[laravel::test]
async fn approval_and_enablement_reject_missing_or_inactive_targets(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-target-validation").await?;

    let missing_account = str::uuid();
    let missing_account_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "missing-account-rule", category_ast(missing_account)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        missing_account_rule.rule_id,
        BusinessRuleStatus::PendingApproval,
        "missing-account-submit",
    )
    .await?;
    let missing_account_approval = transition_rule(
        ws_id,
        user_id,
        missing_account_rule.rule_id,
        BusinessRuleStatus::Approved,
        "missing-account-approve",
    )
    .await;
    assert!(
        missing_account_approval
            .unwrap_err()
            .to_string()
            .contains("target account")
    );

    // Explicit explanatory simulations may materialize invalid/missing targets; the
    // lifecycle control plane alone certifies targets before approval/enablement.
    let simulation_item = create_item(ws_id, user_id, "missing-target-simulation-item").await?;
    let explanatory = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(
            NewRuleSimulationInput {
                workspace_id: ws_id,
                rule_version_ids: vec![missing_account_rule.version_id],
                ingestion_item_ids: vec![simulation_item],
                expires_in_seconds: 60,
                idempotency_key: "missing-target-simulation".into(),
            },
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    assert!(!explanatory.idempotent_replay);

    let inactive_account = custom_account_id(ws_id, "6999", "Inactive target").await?;
    db::query!("UPDATE accounts SET is_active = false WHERE workspace_id = {ws_id} AND id = {inactive_account}")
        .update()
        .await?;
    let inactive_account_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "inactive-account-rule", category_ast(inactive_account)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        inactive_account_rule.rule_id,
        BusinessRuleStatus::PendingApproval,
        "inactive-account-submit",
    )
    .await?;
    let inactive_account_approval = transition_rule(
        ws_id,
        user_id,
        inactive_account_rule.rule_id,
        BusinessRuleStatus::Approved,
        "inactive-account-approve",
    )
    .await;
    assert!(
        inactive_account_approval
            .unwrap_err()
            .to_string()
            .contains("active/postable")
    );

    let missing_party = str::uuid();
    let missing_party_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "missing-party-rule", party_ast(missing_party)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        missing_party_rule.rule_id,
        BusinessRuleStatus::PendingApproval,
        "missing-party-submit",
    )
    .await?;
    let missing_party_approval = transition_rule(
        ws_id,
        user_id,
        missing_party_rule.rule_id,
        BusinessRuleStatus::Approved,
        "missing-party-approve",
    )
    .await;
    assert!(missing_party_approval.unwrap_err().to_string().contains("target party"));

    let inactive_party = party_id(ws_id, "Inactive target party", false).await?;
    let inactive_party_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "inactive-party-rule", party_ast(inactive_party)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        inactive_party_rule.rule_id,
        BusinessRuleStatus::PendingApproval,
        "inactive-party-submit",
    )
    .await?;
    let inactive_party_approval = transition_rule(
        ws_id,
        user_id,
        inactive_party_rule.rule_id,
        BusinessRuleStatus::Approved,
        "inactive-party-approve",
    )
    .await;
    assert!(
        inactive_party_approval
            .unwrap_err()
            .to_string()
            .contains("must exist and be active")
    );

    let live_account = expense_account_id(ws_id).await?;
    let live_rule = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "deactivated-before-enable", category_ast(live_account)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        live_rule.rule_id,
        BusinessRuleStatus::PendingApproval,
        "deactivated-submit",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        live_rule.rule_id,
        BusinessRuleStatus::Approved,
        "deactivated-approve",
    )
    .await?;
    db::query!("UPDATE accounts SET is_active = false WHERE workspace_id = {ws_id} AND id = {live_account}")
        .update()
        .await?;
    let enable_after_deactivation = transition_rule(
        ws_id,
        user_id,
        live_rule.rule_id,
        BusinessRuleStatus::Enabled,
        "deactivated-enable",
    )
    .await;
    assert!(
        enable_after_deactivation
            .unwrap_err()
            .to_string()
            .contains("active/postable")
    );
    Ok(())
}

#[laravel::test]
async fn simulation_materialization_lock_order_smoke_tests_correction_path(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-simulation-lock-order").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "simulation-lock-item").await?;
    let envelope_id: Uuid =
        db::query!("SELECT envelope_id FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id}")
            .scalar()
            .await?
            .expect("simulation item envelope");
    let financial_account_id = financial_account_id(ws_id, "simulation-lock").await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "simulation-lock-rule", category_ast(account_id)),
    )
    .await?;
    let simulate_input = NewRuleSimulationInput {
        workspace_id: ws_id,
        rule_version_ids: vec![created.version_id],
        ingestion_item_ids: vec![item_id],
        expires_in_seconds: 60,
        idempotency_key: "simulation-lock-order".into(),
    };

    // The refresh-database harness serializes most contexts, so this is a smoke
    // regression rather than deadlock-absence proof. The static protocol is the
    // stronger evidence: workspace -> envelope UUIDs -> item UUIDs -> financial
    // accounts -> accounts -> parties, which nests correction envelope->items and
    // proposal items->targets without inversion.
    let simulation_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::simulate(simulate_input, actor(user_id), WorkspaceRole::Owner).await
    });
    let correction_future = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::set_financial_account(ws_id, envelope_id, financial_account_id, actor(user_id)).await
    });
    let (simulation, correction) = tokio::join!(simulation_future, correction_future);
    if let Err(error) = &simulation {
        assert!(
            !error.to_string().contains("deadlock detected"),
            "simulation deadlocked: {error}"
        );
    }
    if let Err(error) = &correction {
        assert!(
            !error.to_string().contains("deadlock detected"),
            "financial-account correction deadlocked: {error}"
        );
    }
    simulation?;
    correction?;
    Ok(())
}

#[laravel::test]
async fn rejected_revision_closes_without_displacing_enabled_base(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-rejected-revision").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "rejected-revision-create", category_ast(account_id)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "rejected-revision-submit-v1",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "rejected-revision-approve-v1",
    )
    .await?;
    let enabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "rejected-revision-enable-v1",
    )
    .await?;
    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 4,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "rejected-revision"}),
        idempotency_key: "rejected-revision-edit".into(),
    };
    let revision = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "rejected-revision-submit-v2",
    )
    .await?;
    let rejected = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Rejected,
        "rejected-revision-reject-v2",
    )
    .await?;
    assert_eq!(rejected.version_id, revision.version_id);
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("rule after rejected revision");
    assert_eq!(rule.status, "enabled");
    assert_eq!(rule.current_enabled_version_id, Some(enabled.version_id));
    assert_eq!(rule.revision_version_id, None);
    assert_eq!(rule.revision_status, None);

    let disabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Disabled,
        "rejected-revision-disable-base",
    )
    .await?;
    assert_eq!(disabled.version_id, enabled.version_id);
    assert_eq!(disabled.canonical_sha256, enabled.canonical_sha256);
    let base_disable_events: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
           AND event_type = 'business_rule.status_changed'
           AND next_status = 'disabled'
           AND rule_version_id = {enabled.version_id}
           AND metadata->>'revision_version_id' IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(base_disable_events, 1);
    let closed_candidate_disable_events: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
           AND event_type = 'business_rule.status_changed'
           AND next_status = 'disabled'
           AND rule_version_id = {revision.version_id}
           AND metadata->>'revision_version_id' IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(closed_candidate_disable_events, 0);
    Ok(())
}

#[laravel::test]
async fn superseded_disabled_revision_closes_without_displacing_enabled_base(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rules-superseded-revision").await?;
    let account_id = expense_account_id(ws_id).await?;
    let created = create_rule(
        ws_id,
        user_id,
        create_input(ws_id, user_id, "superseded-revision-create", category_ast(account_id)),
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "superseded-revision-submit-v1",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "superseded-revision-approve-v1",
    )
    .await?;
    let enabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        "superseded-revision-enable-v1",
    )
    .await?;
    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        priority: 5,
        ast: category_ast(account_id),
        provenance_summary: json!({"source": "superseded-revision"}),
        idempotency_key: "superseded-revision-edit".into(),
    };
    let revision = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        "superseded-revision-submit-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        "superseded-revision-approve-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Disabled,
        "superseded-revision-disable-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Superseded,
        "superseded-revision-supersede-v2",
    )
    .await?;
    let rule: app::models::BusinessRule =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {created.rule_id}")
            .select_one_as()
            .await?
            .expect("rule after superseded revision");
    assert_eq!(rule.status, "enabled");
    assert_eq!(rule.current_enabled_version_id, Some(enabled.version_id));
    assert_eq!(rule.revision_version_id, None);
    assert_eq!(rule.revision_status, None);

    let direct_enabled_swap = db::query!(
        "UPDATE business_rules
         SET current_enabled_version_id = {revision.version_id},
             approved_version_id = {revision.version_id},
             approved_by = (
                 SELECT approved_by FROM business_rule_version_approvals
                 WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
                   AND rule_version_id = {revision.version_id}
             ),
             approved_at = (
                 SELECT approved_at FROM business_rule_version_approvals
                 WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
                   AND rule_version_id = {revision.version_id}
             ),
             lifecycle_version = lifecycle_version + 1,
             updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {created.rule_id}"
    )
    .update()
    .await;
    assert!(
        direct_enabled_swap
            .unwrap_err()
            .to_string()
            .contains("approved pointer moves only through approval or revision activation fencing")
    );

    let disabled = transition_rule(
        ws_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Disabled,
        "superseded-revision-disable-base",
    )
    .await?;
    assert_eq!(disabled.version_id, enabled.version_id);
    assert_eq!(disabled.canonical_sha256, enabled.canonical_sha256);
    let base_disable_events: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
           AND event_type = 'business_rule.status_changed'
           AND next_status = 'disabled'
           AND rule_version_id = {enabled.version_id}
           AND metadata->>'revision_version_id' IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(base_disable_events, 1);
    let revision_disable_events: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
           AND event_type = 'business_rule.status_changed'
           AND next_status = 'disabled'
           AND rule_version_id = {revision.version_id}
           AND metadata->>'revision_version_id' IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(revision_disable_events, 0);
    let direct_substituted_enable =
        with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            db::query!(
                "UPDATE business_rules
         SET status = 'enabled',
             current_enabled_version_id = {revision.version_id},
             approved_version_id = {revision.version_id},
             approved_by = (
                 SELECT approved_by FROM business_rule_version_approvals
                 WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
                   AND rule_version_id = {revision.version_id}
             ),
             approved_at = (
                 SELECT approved_at FROM business_rule_version_approvals
                 WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
                   AND rule_version_id = {revision.version_id}
             ),
             lifecycle_version = lifecycle_version + 1,
             updated_at = now()
         WHERE workspace_id = {ws_id} AND id = {created.rule_id}"
            )
            .update()
            .await
        })
        .await;
    assert!(
        direct_substituted_enable
            .unwrap_err()
            .to_string()
            .contains("approved pointer moves only through approval or revision activation fencing")
    );
    let reenable_input = TransitionBusinessRuleInput {
        workspace_id: ws_id,
        rule_id: created.rule_id,
        target_status: BusinessRuleStatus::Enabled,
        reason: Some("base-reenable-after-superseded-revision".into()),
        idempotency_key: "superseded-revision-reenable-base".into(),
    };
    let reenabled = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::transition(reenable_input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_eq!(reenabled.version_id, enabled.version_id);
    assert_eq!(reenabled.canonical_sha256, enabled.canonical_sha256);
    let base_reenable_events: i64 = db::query!(
        "SELECT COUNT(*) FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {created.rule_id}
           AND event_type = 'business_rule.status_changed'
           AND next_status = 'enabled'
           AND rule_version_id = {enabled.version_id}
           AND reason = 'base-reenable-after-superseded-revision'
           AND metadata->>'revision_version_id' IS NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(base_reenable_events, 1);
    Ok(())
}
