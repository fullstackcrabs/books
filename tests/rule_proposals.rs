use laravel::testing::prelude::*;

use std::str::FromStr;
use std::sync::Arc;

use app::business_rules::{
    BusinessRuleService, BusinessRuleStatus, EditBusinessRuleInput, NewBusinessRuleInput, TransitionBusinessRuleInput,
};
use app::ingestion::{
    IngestionActor, IngestionService, IngestionTargetKind, ItemDirection, NewEnvelope, NewItem, ReviewState,
    SourceChannel,
};
use app::models::WorkspaceRole;
use app::proposals::{
    ApprovalRequestInput, NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalService,
    ReviseProposalInput, SubmitProposalInput, canonical_json,
};
use app::rule_proposals::{GenerateRuleProposalsInput, RuleProposalGenerationOutcome, RuleProposalService};
use app::rules::RuleOrigin;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::numeric::Decimal;
use laravel::queue;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type ProposalItemOutcomeTuple = (String, Option<String>, Option<String>, Option<String>);

async fn setup_workspace(slug: &str) -> laravel::Result<(Uuid, i64)> {
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Rule Proposal Tester', {slug}, 'password', now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");
    let ws_id = str::uuid();
    db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'Rule Proposal Test Co', {slug}, 'PHP', 'Asia/Manila', {user_id})"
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
    amount: &str,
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
                amount: Decimal::from_str(amount).unwrap(),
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
    create_item_with_description(
        workspace_id,
        user_id,
        key,
        "HILLTOP FUEL",
        "hilltop fuel",
        "-54.20000000",
    )
    .await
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

fn exact_unicode_amount_ast(account_id: Uuid) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [
            {"field": "amount", "op": "eq", "value": "-54.20000000", "currency": "PHP"},
            {"field": "description_normalized", "op": "contains_token", "value": "café"}
        ]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    })
}

fn tag_ast(tag: &str) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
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

async fn create_enabled_rule(workspace_id: Uuid, user_id: i64, key: &str, ast: Value) -> laravel::Result<(Uuid, Uuid)> {
    let created = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(
            create_input(workspace_id, user_id, key, ast),
            actor(user_id),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await?;
    transition_rule(
        workspace_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::PendingApproval,
        &format!("{key}-submit"),
    )
    .await?;
    transition_rule(
        workspace_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Approved,
        &format!("{key}-approve"),
    )
    .await?;
    transition_rule(
        workspace_id,
        user_id,
        created.rule_id,
        BusinessRuleStatus::Enabled,
        &format!("{key}-enable"),
    )
    .await?;
    Ok((created.rule_id, created.version_id))
}

async fn generate(
    workspace_id: Uuid,
    user_id: i64,
    item_ids: Vec<Uuid>,
    submit_for_review: bool,
    key: &str,
) -> laravel::Result<RuleProposalGenerationOutcome> {
    let input = GenerateRuleProposalsInput {
        workspace_id,
        ingestion_item_ids: item_ids,
        rule_version_ids: None,
        submit_for_review,
        idempotency_key: key.into(),
    };
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        RuleProposalService::generate(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await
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

fn tag_effect(item_id: Uuid, tag: &str) -> ProposalEffectInput {
    ProposalEffectInput {
        ingestion_item_id: item_id,
        action_family: ProposalActionFamily::AddTag,
        target_account_id: None,
        target_party_id: None,
        tags: vec![tag.into()],
        review_route: None,
    }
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

async fn create_manual_submitted(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    effects: Vec<ProposalEffectInput>,
) -> laravel::Result<app::proposals::ProposalOperationOutcome> {
    let created = create_manual_draft(workspace_id, user_id, key, effects).await?;
    submit_generated(
        workspace_id,
        user_id,
        created.proposal_id,
        created.payload_sha256,
        created.base_state_sha256,
        &format!("{key}-submit"),
    )
    .await
}

#[derive(db::FromRow)]
struct LegacyPayloadSourceRow {
    version_number: i32,
    canonical_payload_json: String,
    payload_sha256: String,
    canonical_base_state_json: String,
    actor_type: String,
    actor_user_id: Option<i64>,
    correlation_id: Uuid,
}

async fn materialize_legacy_v1_payload(
    workspace_id: Uuid,
    user_id: i64,
    proposal_id: Uuid,
    payload_version_id: Uuid,
    review_state_value: &str,
    item_version: i32,
) -> laravel::Result<(Uuid, String, String)> {
    let source: LegacyPayloadSourceRow = db::query!(
        "SELECT version_number, canonical_payload_json, payload_sha256, canonical_base_state_json,
                actor_type, actor_user_id, correlation_id
         FROM proposal_payload_versions
         WHERE workspace_id = {workspace_id} AND id = {payload_version_id}"
    )
    .select_one_as()
    .await?
    .expect("source payload version");
    let mut base: Value = serde_json::from_str(&source.canonical_base_state_json).map_err(laravel::Error::from)?;
    base["schema_version"] = json!("books.proposal.base_state.v1");
    let items = base
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| laravel::Error::msg("legacy fixture base state lacks items"))?;
    for item in items {
        let object = item
            .as_object_mut()
            .ok_or_else(|| laravel::Error::msg("legacy fixture item is not an object"))?;
        object.insert("review_state".into(), json!(review_state_value));
        object.insert("version".into(), json!(item_version));
    }
    let canonical_base = canonical_json(&base)?;
    let mut hash_bytes = b"books.proposal.base_state.v1\0".to_vec();
    hash_bytes.extend_from_slice(canonical_base.as_bytes());
    let base_hash = hex::encode(Sha256::digest(hash_bytes));
    let legacy_payload_version_id = str::uuid();
    let legacy_base_for_sql = canonical_base.clone();
    let legacy_hash_for_sql = base_hash.clone();
    let payload_hash_for_sql = source.payload_sha256.clone();
    let version_number = source.version_number + 1;
    let canonical_payload = source.canonical_payload_json.clone();
    let actor_type = source.actor_type.clone();
    let actor_user_id = source.actor_user_id;
    let correlation_id = source.correlation_id;
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO proposal_payload_versions (
                 id, workspace_id, proposal_id, version_number, schema_version,
                 canonical_payload_json, payload_sha256, canonical_base_state_json, base_state_sha256,
                 actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {legacy_payload_version_id}, {workspace_id}, {proposal_id}, {version_number}, 'books.proposal.payload.v1',
                 {canonical_payload}, {payload_hash_for_sql}, {legacy_base_for_sql}, {legacy_hash_for_sql},
                 {actor_type}, {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "UPDATE proposals
             SET active_payload_version_id = {legacy_payload_version_id},
                 active_payload_sha256 = {payload_hash_for_sql},
                 base_state_sha256 = {legacy_hash_for_sql},
                 updated_at = now()
             WHERE workspace_id = {workspace_id} AND id = {proposal_id}"
        )
        .update()
        .await?;
        db::query!(
            "INSERT INTO proposal_items (
                 id, workspace_id, proposal_id, payload_version_id, ingestion_item_id,
                 action_family, effect, base_entity_refs, open_status, outcome_status, outcome_reason
             )
             SELECT gen_random_uuid(), workspace_id, proposal_id, {legacy_payload_version_id}, ingestion_item_id,
                    action_family, effect, base_entity_refs, open_status, outcome_status, outcome_reason
             FROM proposal_items
             WHERE workspace_id = {workspace_id} AND proposal_id = {proposal_id} AND payload_version_id = {payload_version_id}"
        )
        .insert()
        .await?;
        db::query!(
            "UPDATE proposal_payload_versions
             SET sealed_at = now()
             WHERE workspace_id = {workspace_id} AND id = {legacy_payload_version_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    Ok((legacy_payload_version_id, source.payload_sha256, base_hash))
}

async fn review_state(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<String> {
    db::query!("SELECT review_state FROM ingestion_items WHERE workspace_id = {workspace_id} AND id = {item_id}")
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing review state"))
}

async fn count_table(table: &str, workspace_id: Uuid) -> laravel::Result<i64> {
    match table {
        "rule_evaluations" => db::query!("SELECT COUNT(*) FROM rule_evaluations WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing count")),
        "proposals" => db::query!("SELECT COUNT(*) FROM proposals WHERE workspace_id = {workspace_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing count")),
        "rule_proposal_items" => {
            db::query!("SELECT COUNT(*) FROM rule_proposal_items WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("missing count"))
        }
        "rule_generation_batches" => {
            db::query!("SELECT COUNT(*) FROM rule_generation_batches WHERE workspace_id = {workspace_id}")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("missing count"))
        }
        _ => Err(laravel::Error::msg("unsupported count table")),
    }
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

async fn external_rule_proposal_app() -> laravel::Result<(Application, String)> {
    let database = format!("rule_proposals_external_{}", str::uuid().simple());
    external_admin_execute(format!("CREATE DATABASE {database}")).await?;
    let url = external_database_url(&database)?;
    let app = app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DATABASE_URL", url.clone()), ("ADMIN_DATABASE_URL", url)])
        .create();
    app.command("migrate").await.assert_successful();
    Ok((app, database))
}

async fn cleanup_external_rule_proposal_database(database: String) -> laravel::Result<()> {
    external_admin_execute(format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)")).await
}

async fn wait_for_rule_proposal_lock_waiter(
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
        Err(laravel::Error::msg("timed out waiting for rule-proposal lock waiter"))
    })
    .await
}

struct WorkspaceRuleRaceFixture {
    workspace_id: Uuid,
    user_id: i64,
    rule_id: Uuid,
    item_id: Uuid,
}

async fn external_workspace_rule_fixture(app: &Application, slug: &str) -> laravel::Result<WorkspaceRuleRaceFixture> {
    let fixture_app = app.clone();
    app.scope(async move || {
        let (workspace_id, user_id) = setup_workspace(slug).await?;
        let account_id = expense_account_id(workspace_id).await?;
        let (rule_id, _version_id) =
            create_enabled_rule(workspace_id, user_id, &format!("{slug}-rule"), category_ast(account_id)).await?;
        let item_id = create_item(workspace_id, user_id, &format!("{slug}-item")).await?;
        transition_review_ready(workspace_id, user_id, item_id).await?;
        let _ = fixture_app;
        Ok(WorkspaceRuleRaceFixture {
            workspace_id,
            user_id,
            rule_id,
            item_id,
        })
    })
    .await
}

async fn hold_business_rule_lock(
    app: Application,
    workspace_id: Uuid,
    rule_id: Uuid,
) -> laravel::Result<(
    tokio::task::JoinHandle<laravel::Result<()>>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
)> {
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder = tokio::spawn(async move {
        app.scope(async move || {
            let conn = db::default_connection()?.outside_transaction();
            conn.transaction(async move |tx| {
                db::query!(
                    tx,
                    "SELECT id FROM business_rules WHERE workspace_id = {workspace_id} AND id = {rule_id} FOR UPDATE"
                )
                .statement()
                .await?;
                let _ = locked_tx.send(());
                let _ = release_rx.await;
                Ok(())
            })
            .await
        })
        .await
    });
    Ok((holder, locked_rx, release_tx))
}

#[laravel::test]
async fn two_connection_revision_child_write_does_not_deadlock_generation(_app: Application) -> laravel::Result<()> {
    let (external_app, external_database) = external_rule_proposal_app().await?;
    let fixture = external_workspace_rule_fixture(&external_app, "workspace-proposal-generation").await?;
    let initial = external_app
        .scope(async move || {
            generate(
                fixture.workspace_id,
                fixture.user_id,
                vec![fixture.item_id],
                false,
                "workspace-proposal-generation-initial",
            )
            .await
        })
        .await?;
    let proposal_id = initial.generated_proposals[0].proposal_id;
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let (insert_tx, insert_rx) = tokio::sync::oneshot::channel::<()>();

    let holder_app = external_app.clone();
    let workspace_id = fixture.workspace_id;
    let user_id = fixture.user_id;
    let revision_shape = tokio::spawn(async move {
        holder_app
            .scope(async move || {
                let conn = db::default_connection()?.outside_transaction();
                conn.transaction(async move |tx| {
                    db::query!(
                        tx,
                        "SELECT * FROM proposals WHERE workspace_id = {workspace_id} AND id = {proposal_id} FOR UPDATE"
                    )
                    .statement()
                    .await?;
                    let _ = locked_tx.send(());
                    let _ = insert_rx.await;
                    let event_id = str::uuid();
                    let correlation_id = str::uuid();
                    db::query!(
                        tx,
                        "INSERT INTO proposal_events (
                             id, workspace_id, proposal_id, actor_type, actor_user_id, event_type,
                             previous_status, next_status, metadata, correlation_id
                         ) VALUES (
                             {event_id}, {workspace_id}, {proposal_id}, 'user', {user_id}, 'proposal.revised',
                             'draft', 'draft', '{{}}'::jsonb, {correlation_id}
                         )"
                    )
                    .insert()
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

    let generation_app = external_app.clone();
    let generation = tokio::spawn(async move {
        generation_app
            .scope(async move || {
                generate(
                    workspace_id,
                    user_id,
                    vec![fixture.item_id],
                    false,
                    "workspace-proposal-generation-concurrent",
                )
                .await
            })
            .await
    });
    wait_for_rule_proposal_lock_waiter(&external_app, "SELECT status FROM proposals", 1).await?;
    let _ = insert_tx.send(());

    let generation_result = generation
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    revision_shape
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    generation_result?;
    cleanup_external_rule_proposal_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn two_connection_lifecycle_first_workspace_rule_order_serializes_generation(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_rule_proposal_app().await?;
    let fixture = external_workspace_rule_fixture(&external_app, "workspace-rule-lifecycle-first").await?;
    let (rule_holder, locked_rx, release_tx) =
        hold_business_rule_lock(external_app.clone(), fixture.workspace_id, fixture.rule_id).await?;
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("business-rule holder signal missing"))?;
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));

    let lifecycle_app = external_app.clone();
    let lifecycle_order = order.clone();
    let lifecycle = tokio::spawn(async move {
        let result = lifecycle_app
            .scope(async move || {
                transition_rule(
                    fixture.workspace_id,
                    fixture.user_id,
                    fixture.rule_id,
                    BusinessRuleStatus::Disabled,
                    "workspace-rule-lifecycle-first-disable",
                )
                .await
            })
            .await;
        lifecycle_order.lock().await.push("lifecycle");
        result
    });
    wait_for_rule_proposal_lock_waiter(&external_app, "SELECT * FROM business_rules", 1).await?;

    let generation_app = external_app.clone();
    let generation_order = order.clone();
    let generation = tokio::spawn(async move {
        let result = generation_app
            .scope(async move || {
                generate(
                    fixture.workspace_id,
                    fixture.user_id,
                    vec![fixture.item_id],
                    false,
                    "workspace-rule-lifecycle-first-generation",
                )
                .await
            })
            .await;
        generation_order.lock().await.push("generation");
        result
    });
    wait_for_rule_proposal_lock_waiter(&external_app, "SELECT id FROM workspaces", 1).await?;
    let _ = release_tx.send(());

    let lifecycle_result = lifecycle
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let generation_result = generation
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    rule_holder
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    lifecycle_result?;
    generation_result?;
    assert_eq!(order.lock().await.as_slice(), ["lifecycle", "generation"]);
    cleanup_external_rule_proposal_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn two_connection_generation_first_workspace_rule_order_serializes_lifecycle(
    _app: Application,
) -> laravel::Result<()> {
    let (external_app, external_database) = external_rule_proposal_app().await?;
    let fixture = external_workspace_rule_fixture(&external_app, "workspace-rule-generation-first").await?;
    let (rule_holder, locked_rx, release_tx) =
        hold_business_rule_lock(external_app.clone(), fixture.workspace_id, fixture.rule_id).await?;
    locked_rx
        .await
        .map_err(|_| laravel::Error::msg("business-rule holder signal missing"))?;
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));

    let generation_app = external_app.clone();
    let generation_order = order.clone();
    let generation = tokio::spawn(async move {
        let result = generation_app
            .scope(async move || {
                generate(
                    fixture.workspace_id,
                    fixture.user_id,
                    vec![fixture.item_id],
                    false,
                    "workspace-rule-generation-first-generation",
                )
                .await
            })
            .await;
        generation_order.lock().await.push("generation");
        result
    });
    wait_for_rule_proposal_lock_waiter(&external_app, "FOR UPDATE OF br", 1).await?;

    let lifecycle_app = external_app.clone();
    let lifecycle_order = order.clone();
    let lifecycle = tokio::spawn(async move {
        let result = lifecycle_app
            .scope(async move || {
                transition_rule(
                    fixture.workspace_id,
                    fixture.user_id,
                    fixture.rule_id,
                    BusinessRuleStatus::Disabled,
                    "workspace-rule-generation-first-disable",
                )
                .await
            })
            .await;
        lifecycle_order.lock().await.push("lifecycle");
        result
    });
    wait_for_rule_proposal_lock_waiter(&external_app, "SELECT id FROM workspaces", 1).await?;
    let _ = release_tx.send(());

    let generation_result = generation
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let lifecycle_result = lifecycle
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    rule_holder
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    generation_result?;
    lifecycle_result?;
    assert_eq!(order.lock().await.as_slice(), ["generation", "lifecycle"]);
    cleanup_external_rule_proposal_database(external_database).await?;
    Ok(())
}

#[laravel::test]
async fn generation_creates_exact_evaluation_proposal_provenance_without_applying(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-basic").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item_with_description(
        ws_id,
        user_id,
        "unicode-item",
        "Café RENÉ Fuel",
        "café rené fuel",
        "-54.20000000",
    )
    .await?;
    let (_rule_id, version_id) =
        create_enabled_rule(ws_id, user_id, "unicode-rule", exact_unicode_amount_ast(account_id)).await?;

    let outcome = generate(ws_id, user_id, vec![item_id], false, "gen-basic").await?;
    assert_eq!(outcome.evaluation_count, 1);
    assert_eq!(outcome.generated_proposals.len(), 1);
    assert!(!outcome.idempotent_replay);
    let generated = &outcome.generated_proposals[0];
    assert_eq!(generated.status, "draft");

    let evaluation_outcome: String = db::query!(
        "SELECT outcome FROM rule_evaluations
         WHERE workspace_id = {ws_id} AND simulation_id IS NULL AND rule_version_id = {version_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .expect("production evaluation outcome");
    assert_eq!(evaluation_outcome, "match");
    let hash_len: i64 = db::query!(
        "SELECT length(evaluation_input_sha256) FROM rule_evaluations
         WHERE workspace_id = {ws_id} AND simulation_id IS NULL AND rule_version_id = {version_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .expect("production input hash");
    assert_eq!(hash_len, 64);
    let proposal_status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {generated.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(proposal_status, "draft");
    let link_count: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {generated.proposal_id} AND rule_version_id = {version_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(link_count, 1);
    let provenance_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_proposal_items rpi
         JOIN rule_evaluations re
           ON re.workspace_id = rpi.workspace_id AND re.id = rpi.rule_evaluation_id
         JOIN proposal_items pi
           ON pi.workspace_id = rpi.workspace_id AND pi.proposal_id = rpi.proposal_id AND pi.id = rpi.proposal_item_id
         JOIN proposal_payload_versions ppv
           ON ppv.workspace_id = rpi.workspace_id AND ppv.id = rpi.payload_version_id
         WHERE rpi.workspace_id = {ws_id} AND rpi.proposal_id = {generated.proposal_id}
           AND rpi.ingestion_item_id = {item_id} AND length(rpi.canonical_provenance_sha256) = 64"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        provenance_rows, 1,
        "provenance must join evaluation, proposal item, and payload version exactly"
    );
    let target_in_diff: String = db::query!(
        "SELECT intended_diff_json->>'target_account_id' FROM rule_proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {generated.proposal_id}"
    )
    .scalar()
    .await?
    .expect("intended diff target");
    assert_eq!(target_in_diff, account_id.to_string());
    let action_family: String = db::query!(
        "SELECT action_family FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {generated.proposal_id}"
    )
    .scalar()
    .await?
    .expect("proposal item family");
    assert_eq!(action_family, "assign_category");
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_item_staging_assignments WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 0, "generation must not apply staging effects");
    let application_count: i64 =
        db::query!("SELECT COUNT(*) FROM proposal_effect_applications WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(application_count, 0, "generation must not write application records");
    let journal_count: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(journal_count, 0, "generation must not write accounting journals");
    let statement_line_count: i64 = db::query!("SELECT COUNT(*) FROM statement_lines WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(statement_line_count, 0, "generation must not write statement lines");
    Ok(())
}

#[laravel::test]
async fn generation_replays_exact_key_and_same_state_then_semantic_change_creates_new_audit(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-replay").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "replay-item").await?;
    create_enabled_rule(ws_id, user_id, "replay-rule", category_ast(account_id)).await?;

    let first = generate(ws_id, user_id, vec![item_id], false, "gen-replay").await?;
    let replay = generate(ws_id, user_id, vec![item_id], false, "gen-replay").await?;
    assert!(replay.idempotent_replay);
    let same_state = generate(ws_id, user_id, vec![item_id], false, "gen-replay-different-key").await?;
    assert!(same_state.idempotent_replay);
    assert_eq!(same_state.generation_batch_id, first.generation_batch_id);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 1);
    assert_eq!(count_table("rule_evaluations", ws_id).await?, 1);
    assert_eq!(count_table("proposals", ws_id).await?, 1);

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_items SET description_normalized = 'changed merchant', version = version + 1, updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .update()
        .await
    })
    .await?;
    let changed = generate(ws_id, user_id, vec![item_id], false, "gen-after-change").await?;
    assert!(!changed.idempotent_replay);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 2);
    assert_eq!(count_table("rule_evaluations", ws_id).await?, 2);
    assert_eq!(count_table("proposals", ws_id).await?, 2);

    let conflict = generate(ws_id, user_id, vec![item_id], true, "gen-replay").await;
    assert!(
        conflict.is_err(),
        "same key with different semantic input must conflict"
    );
    Ok(())
}

#[laravel::test]
async fn conflicting_assignment_generates_route_review_without_winning_assignment(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-conflict").await?;
    let left = custom_account_id(ws_id, "6101", "Conflict left").await?;
    let right = custom_account_id(ws_id, "6102", "Conflict right").await?;
    let item_id = create_item(ws_id, user_id, "conflict-item").await?;
    create_enabled_rule(ws_id, user_id, "conflict-left", category_ast(left)).await?;
    create_enabled_rule(ws_id, user_id, "conflict-right", category_ast(right)).await?;

    let outcome = generate(ws_id, user_id, vec![item_id], false, "gen-conflict").await?;
    assert_eq!(outcome.generated_proposals.len(), 1);
    let proposal_id = outcome.generated_proposals[0].proposal_id;
    let families: Vec<String> = db::query!(
        "SELECT action_family FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| row.try_get("action_family"))
    .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(families, vec!["route_review"]);
    let conflict_count: i64 =
        db::query!("SELECT COUNT(*) FROM rule_evaluations WHERE workspace_id = {ws_id} AND outcome = 'conflict'")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(conflict_count, 2);
    assert_eq!(count_table("rule_proposal_items", ws_id).await?, 2);
    let review_state: String =
        db::query!("SELECT review_state FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id}")
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("missing conflict item review state"))?;
    assert_eq!(
        review_state, "unreviewed",
        "route-review proposals must not apply review transitions"
    );
    Ok(())
}

#[laravel::test]
async fn open_overlap_is_explicitly_reported_and_not_duplicated(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-overlap").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "overlap-item").await?;
    create_enabled_rule(ws_id, user_id, "overlap-rule", category_ast(account_id)).await?;

    let manual = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let created = ProposalService::create_draft(
            NewProposalInput {
                workspace_id: ws_id,
                proposal_type: "staged_row_effects".into(),
                idempotency_key: "manual-overlap-create".into(),
                effects: vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::AssignCategory,
                    target_account_id: Some(account_id),
                    target_party_id: None,
                    tags: Vec::new(),
                    review_route: None,
                }],
                agent_provenance: None,
                rule_version_id: None,
                simulation_id: None,
            },
            actor(user_id),
        )
        .await?;
        ProposalService::submit(
            SubmitProposalInput {
                workspace_id: ws_id,
                proposal_id: created.proposal_id,
                expected_payload_sha256: created.payload_sha256,
                expected_base_state_sha256: created.base_state_sha256,
                idempotency_key: "manual-overlap-submit".into(),
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    assert_eq!(manual.status, "pending_review");

    let outcome = generate(ws_id, user_id, vec![item_id], false, "gen-overlap").await?;
    assert_eq!(outcome.generated_proposals.len(), 0);
    assert_eq!(outcome.overlap_conflicts.len(), 1);
    assert_eq!(outcome.overlap_conflicts[0].existing_proposal_id, manual.proposal_id);
    assert_eq!(count_table("proposals", ws_id).await?, 1);
    let stored_conflicts: i64 = db::query!(
        "SELECT COALESCE(jsonb_array_length(result_json->'overlap_conflicts'), 0)
         FROM rule_generation_batches WHERE workspace_id = {ws_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(stored_conflicts, 1);

    let manual_item_id: Uuid =
        db::query!("SELECT id FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {manual.proposal_id}")
            .scalar()
            .await?
            .expect("manual proposal item");
    let direct_cancel = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposal_items
             SET open_status = NULL, outcome_status = 'cancelled', outcome_reason = 'source_rule_disabled', updated_at = now()
             WHERE workspace_id = {ws_id} AND proposal_id = {manual.proposal_id} AND id = {manual_item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        direct_cancel.is_err(),
        "source-rule cancellation exception must not apply to non-rule-generated items"
    );

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(
            ws_id,
            manual.proposal_id,
            actor(user_id),
            Some("manual_cleanup".into()),
        )
        .await
    })
    .await?;
    let cleared = generate(ws_id, user_id, vec![item_id], false, "gen-overlap-cleared").await?;
    assert!(
        !cleared.idempotent_replay,
        "clearing an open overlap is generation-relevant state and must not replay the blocked outcome"
    );
    assert_eq!(cleared.generated_proposals.len(), 1);
    assert!(cleared.overlap_conflicts.is_empty());
    Ok(())
}

#[laravel::test]
async fn disabling_rule_prevents_new_generation_and_cancels_sole_unapproved_items(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-disable").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "disable-item").await?;
    let (rule_id, _version_id) = create_enabled_rule(ws_id, user_id, "disable-rule", category_ast(account_id)).await?;
    let outcome = generate(ws_id, user_id, vec![item_id], true, "gen-disable").await?;
    let proposal_id = outcome.generated_proposals[0].proposal_id;
    assert_eq!(outcome.generated_proposals[0].status, "pending_review");

    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Disabled,
        "disable-rule-transition",
    )
    .await?;
    let status: String = db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
        .scalar()
        .await?
        .expect("proposal status after disable");
    assert_eq!(status, "cancelled");
    let cancellation_events: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_events WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND event_type = 'proposal.cancelled'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(cancellation_events, 1);
    let item_outcome_reason: String = db::query!(
        "SELECT outcome_reason FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id}"
    )
    .scalar()
    .await?
    .expect("cancelled proposal item outcome reason");
    assert_eq!(item_outcome_reason, "source_rule_disabled");

    let after = generate(ws_id, user_id, vec![item_id], true, "gen-after-disable").await?;
    assert_eq!(after.evaluation_count, 0);
    assert_eq!(after.generated_proposals.len(), 0);
    Ok(())
}

#[laravel::test]
async fn disabling_one_rule_cancels_only_sole_generated_items_in_mixed_proposal(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-mixed-disable").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "mixed-item").await?;
    let (category_rule_id, _category_version) =
        create_enabled_rule(ws_id, user_id, "mixed-category", category_ast(account_id)).await?;
    create_enabled_rule(ws_id, user_id, "mixed-tag", tag_ast("keep-me")).await?;
    let outcome = generate(ws_id, user_id, vec![item_id], true, "gen-mixed-disable").await?;
    let proposal_id = outcome.generated_proposals[0].proposal_id;

    transition_rule(
        ws_id,
        user_id,
        category_rule_id,
        BusinessRuleStatus::Disabled,
        "mixed-disable-transition",
    )
    .await?;
    let status: String = db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
        .scalar()
        .await?
        .expect("mixed proposal status");
    assert_eq!(
        status, "pending_review",
        "mixed proposal remains for unaffected rule effects"
    );
    let rows: Vec<(String, Option<String>, Option<String>)> = db::query!(
        "SELECT action_family, open_status, outcome_status FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get("action_family")?,
            row.try_get("open_status")?,
            row.try_get("outcome_status")?,
        ))
    })
    .collect::<laravel::Result<Vec<_>>>()?;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().any(|(family, open, outcome)| {
            family == "assign_category" && open.is_none() && outcome.as_deref() == Some("cancelled")
        }),
        "sole disabled-rule category item must be cancelled: {rows:?}"
    );
    assert!(
        rows.iter().any(|(family, open, outcome)| {
            family == "add_tag" && open.as_deref() == Some("pending_review") && outcome.is_none()
        }),
        "unaffected tag item must remain pending: {rows:?}"
    );

    let mixed_item_id: Uuid = db::query!(
        "SELECT id FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND action_family = 'add_tag'"
    )
    .scalar()
    .await?
    .expect("mixed tag item id");
    let direct_mixed_cancel = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposal_items
             SET open_status = NULL, outcome_status = 'cancelled', outcome_reason = 'source_rule_disabled', updated_at = now()
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND id = {mixed_item_id}"
        )
        .update()
        .await
    })
    .await;
    assert!(
        direct_mixed_cancel.is_err(),
        "direct SQL must not use source-rule cancellation to clear mixed-provenance items"
    );

    transition_rule(
        ws_id,
        user_id,
        category_rule_id,
        BusinessRuleStatus::Enabled,
        "mixed-reenable-transition",
    )
    .await?;
    let regenerated = generate(ws_id, user_id, vec![item_id], false, "gen-mixed-after-reenable").await?;
    assert!(
        !regenerated.idempotent_replay,
        "per-item source-rule cancellation must invalidate replay after the rule is re-enabled"
    );
    assert_eq!(regenerated.generated_proposals.len(), 1);
    assert_eq!(regenerated.overlap_conflicts.len(), 1);
    assert_eq!(regenerated.overlap_conflicts[0].action_family, "add_tag");
    Ok(())
}

#[laravel::test]
async fn submitting_mixed_draft_does_not_reopen_source_rule_cancelled_items(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-mixed-draft-submit").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "mixed-draft-submit-item").await?;
    let (category_rule_id, _category_version) =
        create_enabled_rule(ws_id, user_id, "mixed-draft-submit-category", category_ast(account_id)).await?;
    create_enabled_rule(ws_id, user_id, "mixed-draft-submit-tag", tag_ast("survives-submit")).await?;
    let generated = generate(ws_id, user_id, vec![item_id], false, "gen-mixed-draft-submit").await?;
    let generated_proposal = generated.generated_proposals[0].clone();
    assert_eq!(generated_proposal.status, "draft");
    assert_eq!(generated_proposal.proposal_item_ids.len(), 2);

    transition_rule(
        ws_id,
        user_id,
        category_rule_id,
        BusinessRuleStatus::Disabled,
        "mixed-draft-submit-disable-category",
    )
    .await?;
    let payload_sha256 = generated_proposal.payload_sha256.clone();
    let base_state_sha256 = generated_proposal.base_state_sha256.clone();
    let proposal_id = generated_proposal.proposal_id;
    let submitted = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(
            SubmitProposalInput {
                workspace_id: ws_id,
                proposal_id,
                expected_payload_sha256: payload_sha256,
                expected_base_state_sha256: base_state_sha256,
                idempotency_key: "mixed-draft-submit-submit".into(),
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    assert_eq!(submitted.status, "pending_review");

    let rows: Vec<ProposalItemOutcomeTuple> = db::query!(
        "SELECT action_family, open_status, outcome_status, outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get("action_family")?,
            row.try_get("open_status")?,
            row.try_get("outcome_status")?,
            row.try_get("outcome_reason")?,
        ))
    })
    .collect::<laravel::Result<Vec<_>>>()?;
    assert!(
        rows.iter().any(|(family, open, outcome, reason)| {
            family == "assign_category"
                && open.is_none()
                && outcome.as_deref() == Some("cancelled")
                && reason.as_deref() == Some("source_rule_disabled")
        }),
        "submission must not reopen or rewrite the source-rule-cancelled category row: {rows:?}"
    );
    assert!(
        rows.iter().any(|(family, open, outcome, _reason)| {
            family == "add_tag" && open.as_deref() == Some("pending_review") && outcome.is_none()
        }),
        "submission must still open the unresolved mixed tag row: {rows:?}"
    );
    Ok(())
}

#[laravel::test]
async fn cancelling_mixed_proposal_preserves_source_rule_cancellation_outcome(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-mixed-cancel-preserve").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "mixed-cancel-preserve-item").await?;
    let (category_rule_id, _category_version) = create_enabled_rule(
        ws_id,
        user_id,
        "mixed-cancel-preserve-category",
        category_ast(account_id),
    )
    .await?;
    create_enabled_rule(
        ws_id,
        user_id,
        "mixed-cancel-preserve-tag",
        tag_ast("cancel-with-proposal"),
    )
    .await?;
    let generated = generate(ws_id, user_id, vec![item_id], true, "gen-mixed-cancel-preserve").await?;
    let proposal_id = generated.generated_proposals[0].proposal_id;
    assert_eq!(generated.generated_proposals[0].status, "pending_review");

    transition_rule(
        ws_id,
        user_id,
        category_rule_id,
        BusinessRuleStatus::Disabled,
        "mixed-cancel-preserve-disable-category",
    )
    .await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(
            ws_id,
            proposal_id,
            actor(user_id),
            Some("manual cancellation after source-rule disablement".into()),
        )
        .await
    })
    .await?;

    let rows: Vec<ProposalItemOutcomeTuple> = db::query!(
        "SELECT action_family, open_status, outcome_status, outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get("action_family")?,
            row.try_get("open_status")?,
            row.try_get("outcome_status")?,
            row.try_get("outcome_reason")?,
        ))
    })
    .collect::<laravel::Result<Vec<_>>>()?;
    assert!(
        rows.iter().any(|(family, open, outcome, reason)| {
            family == "assign_category"
                && open.is_none()
                && outcome.as_deref() == Some("cancelled")
                && reason.as_deref() == Some("source_rule_disabled")
        }),
        "whole-proposal cancellation must preserve pre-existing source-rule cancellation provenance: {rows:?}"
    );
    assert!(
        rows.iter().any(|(family, open, outcome, reason)| {
            family == "add_tag"
                && open.is_none()
                && outcome.as_deref() == Some("cancelled")
                && reason.as_deref() == Some("proposal_cancelled")
        }),
        "whole-proposal cancellation must still close unresolved rows exactly: {rows:?}"
    );
    Ok(())
}

#[laravel::test]
async fn approval_never_reopens_or_rewrites_source_rule_cancelled_items(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-mixed-approval-preserve").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "mixed-approval-preserve-item").await?;
    let (category_rule_id, _category_version) = create_enabled_rule(
        ws_id,
        user_id,
        "mixed-approval-preserve-category",
        category_ast(account_id),
    )
    .await?;
    create_enabled_rule(
        ws_id,
        user_id,
        "mixed-approval-preserve-tag",
        tag_ast("approval-survivor"),
    )
    .await?;
    let generated = generate(ws_id, user_id, vec![item_id], true, "gen-mixed-approval-preserve").await?;
    let generated_proposal = generated.generated_proposals[0].clone();
    let proposal_id = generated_proposal.proposal_id;
    transition_rule(
        ws_id,
        user_id,
        category_rule_id,
        BusinessRuleStatus::Disabled,
        "mixed-approval-preserve-disable-category",
    )
    .await?;

    let category_item_id: Uuid = db::query!(
        "SELECT id FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND action_family = 'assign_category'"
    )
    .scalar()
    .await?
    .expect("category proposal item");
    let tag_item_id: Uuid = db::query!(
        "SELECT id FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND action_family = 'add_tag'"
    )
    .scalar()
    .await?
    .expect("tag proposal item");
    let nonce: Uuid = db::query!("SELECT nonce FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
        .scalar()
        .await?
        .expect("pending proposal nonce");
    let payload_version_id = generated_proposal.payload_version_id;
    let payload_sha256 = generated_proposal.payload_sha256.clone();
    let base_state_sha256 = generated_proposal.base_state_sha256.clone();
    let terminal_payload_sha256 = payload_sha256.clone();
    let terminal_base_state_sha256 = base_state_sha256.clone();
    let terminal_selection = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(
            ws_id,
            ApprovalRequestInput {
                workspace_id: ws_id,
                proposal_id,
                payload_version_id,
                payload_sha256: terminal_payload_sha256,
                base_state_sha256: terminal_base_state_sha256,
                nonce,
                selected_proposal_item_ids: vec![category_item_id],
                idempotency_key: "mixed-approval-select-terminal".into(),
            },
            actor(user_id),
        )
        .await
    })
    .await;
    assert!(
        terminal_selection.is_err(),
        "approval must reject selection of an item already terminally cancelled by source-rule disablement"
    );
    let still_pending: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
            .scalar()
            .await?
            .expect("proposal status after rejected terminal selection");
    assert_eq!(still_pending, "pending_review");

    let approval = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(
            ws_id,
            ApprovalRequestInput {
                workspace_id: ws_id,
                proposal_id,
                payload_version_id,
                payload_sha256,
                base_state_sha256,
                nonce,
                selected_proposal_item_ids: vec![tag_item_id],
                idempotency_key: "mixed-approval-select-open-tag".into(),
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    assert_eq!(approval.applied_count + approval.skipped_already_applied_count, 1);

    let rows: Vec<ProposalItemOutcomeTuple> = db::query!(
        "SELECT action_family, open_status, outcome_status, outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get("action_family")?,
            row.try_get("open_status")?,
            row.try_get("outcome_status")?,
            row.try_get("outcome_reason")?,
        ))
    })
    .collect::<laravel::Result<Vec<_>>>()?;
    assert!(
        rows.iter().any(|(family, open, outcome, reason)| {
            family == "assign_category"
                && open.is_none()
                && outcome.as_deref() == Some("cancelled")
                && reason.as_deref() == Some("source_rule_disabled")
        }),
        "approval must preserve the closed source-rule cancellation row exactly: {rows:?}"
    );
    assert!(
        rows.iter().any(|(family, open, outcome, _reason)| {
            family == "add_tag" && open.is_none() && outcome.as_deref() == Some("applied")
        }),
        "approval must still apply the selected unresolved tag row: {rows:?}"
    );
    Ok(())
}

#[laravel::test]
async fn disabling_rule_cancels_pending_work_generated_by_superseded_prior_version(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-revision-disable").await?;
    let account_v1 = custom_account_id(ws_id, "6301", "Revision target v1").await?;
    let account_v2 = custom_account_id(ws_id, "6302", "Revision target v2").await?;
    let item_id = create_item(ws_id, user_id, "revision-disable-item").await?;
    let (rule_id, version_v1) =
        create_enabled_rule(ws_id, user_id, "revision-disable-rule", category_ast(account_v1)).await?;
    let generated = generate(ws_id, user_id, vec![item_id], true, "gen-revision-disable").await?;
    let proposal_id = generated.generated_proposals[0].proposal_id;
    assert_eq!(generated.generated_proposals[0].status, "pending_review");
    assert_eq!(count_table("rule_proposal_items", ws_id).await?, 1);

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id,
        priority: 0,
        ast: category_ast(account_v2),
        provenance_summary: json!({"revision": "v2"}),
        idempotency_key: "revision-disable-edit-v2".into(),
    };
    let revision = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    assert_ne!(revision.version_id, version_v1);
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::PendingApproval,
        "revision-disable-submit-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Approved,
        "revision-disable-approve-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Enabled,
        "revision-disable-enable-v2",
    )
    .await?;
    let before_disable: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
            .scalar()
            .await?
            .expect("proposal status before revision disable");
    assert_eq!(before_disable, "pending_review");

    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Disabled,
        "revision-disable-disable-rule",
    )
    .await?;
    let after_disable: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
            .scalar()
            .await?
            .expect("proposal status after revision disable");
    assert_eq!(
        after_disable, "cancelled",
        "disablement must close unapproved work generated by any version of the same rule"
    );
    let outcome_reason: String = db::query!(
        "SELECT outcome_reason FROM proposal_items WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id}"
    )
    .scalar()
    .await?
    .expect("revision proposal item outcome reason");
    assert_eq!(outcome_reason, "source_rule_disabled");
    Ok(())
}

#[laravel::test]
async fn disabling_unactivated_revision_does_not_cancel_enabled_base_rule_work(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-revision-only-disable").await?;
    let account_v1 = custom_account_id(ws_id, "6401", "Revision-only base target").await?;
    let account_v2 = custom_account_id(ws_id, "6402", "Revision-only candidate target").await?;
    let item_id = create_item(ws_id, user_id, "revision-only-disable-item").await?;
    let (rule_id, _version_v1) =
        create_enabled_rule(ws_id, user_id, "revision-only-disable-rule", category_ast(account_v1)).await?;
    let generated = generate(ws_id, user_id, vec![item_id], true, "gen-revision-only-disable").await?;
    let proposal_id = generated.generated_proposals[0].proposal_id;

    let edit = EditBusinessRuleInput {
        workspace_id: ws_id,
        rule_id,
        priority: 0,
        ast: category_ast(account_v2),
        provenance_summary: json!({"revision": "unactivated-disable"}),
        idempotency_key: "revision-only-disable-edit-v2".into(),
    };
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::edit(edit, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::PendingApproval,
        "revision-only-disable-submit-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Approved,
        "revision-only-disable-approve-v2",
    )
    .await?;
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Disabled,
        "revision-only-disable-disable-v2",
    )
    .await?;

    let status: String = db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
        .scalar()
        .await?
        .expect("proposal status after revision-only disable");
    assert_eq!(
        status, "pending_review",
        "closing an unactivated revision must not disable the still-enabled base rule or cancel its work"
    );
    Ok(())
}

#[laravel::test]
async fn generation_audit_tables_are_immutable_and_tenant_scoped(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-audit").await?;
    let (other_ws, other_user) = setup_workspace("rulegen-other").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "audit-item").await?;
    let (_audit_rule_id, audit_version_id) =
        create_enabled_rule(ws_id, user_id, "audit-rule", category_ast(account_id)).await?;
    generate(ws_id, user_id, vec![item_id], false, "gen-audit").await?;

    let update_batch = db::query!("UPDATE rule_generation_batches SET result_json = '{{}}'::jsonb")
        .update()
        .await;
    assert!(
        update_batch.is_err(),
        "generation batches must reject direct-SQL mutation"
    );
    let update_link = db::query!("UPDATE rule_proposal_items SET intended_diff_json = '{{}}'::jsonb")
        .update()
        .await;
    assert!(
        update_link.is_err(),
        "rule proposal links must reject direct-SQL mutation"
    );

    #[derive(db::FromRow)]
    struct ProvenanceRow {
        workspace_id: Uuid,
        rule_evaluation_id: Uuid,
        rule_version_id: Uuid,
        proposal_id: Uuid,
        proposal_item_id: Uuid,
        payload_version_id: Uuid,
        canonical_provenance_sha256: String,
    }
    let provenance = db::query!(
        "SELECT workspace_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
                payload_version_id, canonical_provenance_sha256
         FROM rule_proposal_items WHERE workspace_id = {ws_id} LIMIT 1"
    )
    .select_one_as::<ProvenanceRow>()
    .await?
    .ok_or_else(|| laravel::Error::msg("missing rule proposal provenance fixture"))?;
    let link_ws = provenance.workspace_id;
    let evaluation_id = provenance.rule_evaluation_id;
    let rule_version_id = provenance.rule_version_id;
    let proposal_id = provenance.proposal_id;
    let proposal_item_id = provenance.proposal_item_id;
    let payload_version_id = provenance.payload_version_id;
    let provenance_hash = provenance.canonical_provenance_sha256;
    let bad_link_id = str::uuid();
    let bad_correlation_id = str::uuid();
    let bad_actor_type = "system";
    let bad_diff = json!({"action_family": "add_tag"});
    let mismatched_insert = db::query!(
        "INSERT INTO rule_proposal_items (
             id, workspace_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
             payload_version_id, ingestion_item_id, action_family, intended_diff_json,
             canonical_provenance_sha256, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {bad_link_id}, {link_ws}, {evaluation_id}, {rule_version_id}, {proposal_id}, {proposal_item_id},
             {payload_version_id}, {item_id}, 'add_tag', {bad_diff},
             {provenance_hash}, {bad_actor_type}, NULL, {bad_correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        mismatched_insert.is_err(),
        "rule proposal links must reject direct-SQL provenance inconsistent with the proposal item"
    );

    let simulation_id = str::uuid();
    let simulation_correlation_id = str::uuid();
    let rule_snapshots_json = json!([{"rule_version_id": audit_version_id}]);
    db::query!(
        "INSERT INTO rule_simulations (
             id, workspace_id, schema_version, evaluator_version, normalizer_version,
             workspace_timezone, workspace_currency, canonical_snapshot_json, snapshot_sha256,
             input_rows_json, rule_snapshots_json, target_snapshots_json, expires_at,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {simulation_id}, {ws_id}, 1, 1, 1,
             'Asia/Manila', 'PHP', '{{}}', '0000000000000000000000000000000000000000000000000000000000000000',
             '[]'::jsonb, {rule_snapshots_json}, '{{}}'::jsonb, now() + INTERVAL '1 hour',
             'system', NULL, {simulation_correlation_id}
         )"
    )
    .insert()
    .await?;
    let evaluation_output = json!({"matched": false});
    let evaluation_input = json!({"schema_version": 1});
    let input_hash = "1111111111111111111111111111111111111111111111111111111111111111";
    let json_only_evaluation_id = str::uuid();
    let hash_only_evaluation_id = str::uuid();
    let missing_production_evaluation_id = str::uuid();
    let valid_simulation_evaluation_id = str::uuid();
    let json_only_simulation = db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {json_only_evaluation_id}, {ws_id}, {simulation_id}, {audit_version_id}, {item_id},
             'no_match', {evaluation_output}, 1, 1, 1, {evaluation_input}, NULL
         )"
    )
    .insert()
    .await;
    assert!(
        json_only_simulation.is_err(),
        "simulation evaluations must reject production input JSON without its paired hash"
    );
    let hash_only_simulation = db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {hash_only_evaluation_id}, {ws_id}, {simulation_id}, {audit_version_id}, {item_id},
             'no_match', {evaluation_output}, 1, 1, 1, NULL, {input_hash}
         )"
    )
    .insert()
    .await;
    assert!(
        hash_only_simulation.is_err(),
        "simulation evaluations must reject production input hash without its paired JSON"
    );
    let missing_production_input = db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {missing_production_evaluation_id}, {ws_id}, NULL, {audit_version_id}, {item_id},
             'no_match', {evaluation_output}, 1, 1, 1, NULL, NULL
         )"
    )
    .insert()
    .await;
    assert!(
        missing_production_input.is_err(),
        "production evaluations must require both exact input JSON and hash"
    );
    let valid_simulation_evaluation = db::query!(
        "INSERT INTO rule_evaluations (
             id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
             outcome, output_json, schema_version, evaluator_version, normalizer_version,
             evaluation_input_json, evaluation_input_sha256
         ) VALUES (
             {valid_simulation_evaluation_id}, {ws_id}, {simulation_id}, {audit_version_id}, {item_id},
             'no_match', {evaluation_output}, 1, 1, 1, NULL, NULL
         )"
    )
    .insert()
    .await;
    assert!(
        valid_simulation_evaluation.is_ok(),
        "simulation evaluations remain valid when both production input fields are null"
    );

    let visible_elsewhere: i64 =
        with_workspace_context(other_ws, Some(other_user), WorkspaceRole::Owner, async move |_ctx| {
            db::query!("SELECT COUNT(*) FROM rule_evaluations")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("missing cross-workspace count"))
        })
        .await?;
    assert_eq!(visible_elsewhere, 0, "production evaluations must be tenant isolated");
    Ok(())
}

#[laravel::test]
async fn inactive_target_is_not_proposed_and_reactivation_is_a_new_semantic_generation(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-target").await?;
    let account_id = custom_account_id(ws_id, "6201", "Toggle target").await?;
    let item_id = create_item(ws_id, user_id, "target-item").await?;
    create_enabled_rule(ws_id, user_id, "target-rule", category_ast(account_id)).await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE accounts SET is_active = false, updated_at = now() WHERE workspace_id = {ws_id} AND id = {account_id}")
            .update()
            .await
    })
    .await?;

    let inactive = generate(ws_id, user_id, vec![item_id], false, "gen-target-inactive").await?;
    assert_eq!(inactive.generated_proposals.len(), 0);
    assert_eq!(inactive.invalid_effect_targets.len(), 1);
    assert_eq!(inactive.invalid_effect_targets[0].reason, "target_inactive");

    let manual_target = custom_account_id(ws_id, "6202", "Manual overlap target").await?;
    let manual = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let created = ProposalService::create_draft(
            NewProposalInput {
                workspace_id: ws_id,
                proposal_type: "staged_row_effects".into(),
                idempotency_key: "inactive-target-manual-create".into(),
                effects: vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::AssignCategory,
                    target_account_id: Some(manual_target),
                    target_party_id: None,
                    tags: Vec::new(),
                    review_route: None,
                }],
                agent_provenance: None,
                rule_version_id: None,
                simulation_id: None,
            },
            actor(user_id),
        )
        .await?;
        ProposalService::submit(
            SubmitProposalInput {
                workspace_id: ws_id,
                proposal_id: created.proposal_id,
                expected_payload_sha256: created.payload_sha256,
                expected_base_state_sha256: created.base_state_sha256,
                idempotency_key: "inactive-target-manual-submit".into(),
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    let covered = generate(ws_id, user_id, vec![item_id], false, "gen-target-inactive-covered").await?;
    assert_eq!(covered.generated_proposals.len(), 0);
    assert_eq!(covered.invalid_effect_targets.len(), 1);
    assert_eq!(covered.overlap_conflicts.len(), 1);
    assert_eq!(covered.overlap_conflicts[0].existing_proposal_id, manual.proposal_id);

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE accounts SET is_active = true, updated_at = now() WHERE workspace_id = {ws_id} AND id = {account_id}")
            .update()
            .await
    })
    .await?;
    let active = generate(ws_id, user_id, vec![item_id], false, "gen-target-active").await?;
    assert!(!active.idempotent_replay);
    assert_eq!(
        active.generated_proposals.len(),
        0,
        "manual overlap must still block reactivated target"
    );
    assert_eq!(active.overlap_conflicts.len(), 1);
    assert!(active.invalid_effect_targets.is_empty());
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 3);

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!("UPDATE accounts SET name = 'Renamed toggle target', updated_at = now() WHERE workspace_id = {ws_id} AND id = {account_id}")
            .update()
            .await
    })
    .await?;
    let renamed = generate(ws_id, user_id, vec![item_id], false, "gen-target-renamed").await?;
    assert!(
        !renamed.idempotent_replay,
        "target snapshot changes must produce a fresh generation instead of replaying a stale base state"
    );
    assert_eq!(renamed.generated_proposals.len(), 0);
    assert_eq!(renamed.overlap_conflicts.len(), 1);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 4);
    Ok(())
}

#[laravel::test]
async fn nonmatching_rule_persistently_explains_no_match_without_proposal(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-no-match").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "no-match-item").await?;
    let inflow_ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "inflow"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    });
    let (_rule_id, version_id) = create_enabled_rule(ws_id, user_id, "no-match-rule", inflow_ast).await?;

    let outcome = generate(ws_id, user_id, vec![item_id], false, "gen-no-match").await?;
    assert_eq!(outcome.evaluation_count, 1);
    assert_eq!(outcome.generated_proposals.len(), 0);
    let evaluation: Option<(String, bool)> = db::query!(
        "SELECT outcome, COALESCE(output_json->>'matched', 'false')::boolean AS matched
         FROM rule_evaluations
         WHERE workspace_id = {ws_id} AND rule_version_id = {version_id} AND ingestion_item_id = {item_id}"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| Ok((row.try_get("outcome")?, row.try_get("matched")?)))
    .collect::<laravel::Result<Vec<_>>>()?
    .into_iter()
    .next();
    assert_eq!(evaluation, Some(("no_match".into(), false)));
    Ok(())
}

#[laravel::test]
async fn generation_replay_precedes_capability_but_agent_is_not_a_production_generator(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-auth").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "auth-item").await?;
    create_enabled_rule(ws_id, user_id, "auth-rule", category_ast(account_id)).await?;
    let first = generate(ws_id, user_id, vec![item_id], false, "gen-auth").await?;

    let input = GenerateRuleProposalsInput {
        workspace_id: ws_id,
        ingestion_item_ids: vec![item_id],
        rule_version_ids: None,
        submit_for_review: false,
        idempotency_key: "gen-auth".into(),
    };
    let replay = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Viewer, {
        let input = input.clone();
        async move |_ctx| RuleProposalService::generate(input, actor(user_id), WorkspaceRole::Viewer).await
    })
    .await?;
    assert!(replay.idempotent_replay);
    assert_eq!(replay.generation_batch_id, first.generation_batch_id);

    let first_time_viewer_input = GenerateRuleProposalsInput {
        idempotency_key: "gen-auth-viewer-first".into(),
        ..input.clone()
    };
    let first_time_viewer = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Viewer, async move |_ctx| {
        RuleProposalService::generate(first_time_viewer_input, actor(user_id), WorkspaceRole::Viewer).await
    })
    .await;
    assert!(
        first_time_viewer.is_err(),
        "first-time viewer generation must be forbidden"
    );

    let agent_input = GenerateRuleProposalsInput {
        idempotency_key: "gen-auth-agent".into(),
        ..input
    };
    let agent = with_workspace_context(ws_id, None, WorkspaceRole::Owner, async move |_ctx| {
        RuleProposalService::generate(
            agent_input,
            IngestionActor {
                actor_type: app::ingestion::ActorType::Agent,
                user_id: None,
                correlation_id: str::uuid(),
            },
            WorkspaceRole::Owner,
        )
        .await
    })
    .await;
    assert!(
        agent.is_err(),
        "agents must not directly generate production rule proposals"
    );
    Ok(())
}

#[laravel::test]
async fn cancelling_generated_draft_is_new_semantic_state_not_replay(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-cancel-regen").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "cancel-regen-item").await?;
    create_enabled_rule(ws_id, user_id, "cancel-regen-rule", category_ast(account_id)).await?;
    let first = generate(ws_id, user_id, vec![item_id], false, "gen-cancel-regen-first").await?;
    let first_proposal = first.generated_proposals[0].proposal_id;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(
            ws_id,
            first_proposal,
            actor(user_id),
            Some("rejected_suggestion".into()),
        )
        .await
    })
    .await?;
    let second = generate(ws_id, user_id, vec![item_id], false, "gen-cancel-regen-second").await?;
    assert!(
        !second.idempotent_replay,
        "cancellation of the prior generated proposal must invalidate fingerprint replay"
    );
    assert_eq!(second.generated_proposals.len(), 1);
    assert_ne!(second.generated_proposals[0].proposal_id, first_proposal);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 2);
    assert_eq!(count_table("proposals", ws_id).await?, 2);
    Ok(())
}

#[laravel::test]
async fn already_applied_effect_is_explicitly_skipped_without_duplicate_proposal(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-already-applied").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "already-applied-item").await?;
    create_enabled_rule(ws_id, user_id, "already-applied-rule", category_ast(account_id)).await?;
    let assignment_id = str::uuid();
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "INSERT INTO ingestion_item_staging_assignments (id, workspace_id, item_id, assigned_account_id, tags)
             VALUES ({assignment_id}, {ws_id}, {item_id}, {account_id}, '[]'::jsonb)"
        )
        .insert()
        .await
    })
    .await?;

    let outcome = generate(ws_id, user_id, vec![item_id], false, "gen-already-applied").await?;
    assert_eq!(outcome.evaluation_count, 1);
    assert_eq!(outcome.generated_proposals.len(), 0);
    assert_eq!(outcome.already_applied_effects.len(), 1);
    assert_eq!(outcome.already_applied_effects[0].action_family, "assign_category");
    assert_eq!(count_table("proposals", ws_id).await?, 0);
    Ok(())
}

#[laravel::test]
async fn pending_generated_proposal_replays_same_state_without_self_overlap_invalidation(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-pending-replay").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "pending-replay-item").await?;
    create_enabled_rule(ws_id, user_id, "pending-replay-rule", category_ast(account_id)).await?;

    let first = generate(ws_id, user_id, vec![item_id], true, "gen-pending-replay").await?;
    assert_eq!(first.generated_proposals[0].status, "pending_review");
    let replay = generate(ws_id, user_id, vec![item_id], true, "gen-pending-replay-other-key").await?;
    assert!(
        replay.idempotent_replay,
        "the proposal opened by the first generation is an output of that generation, not a new overlap input"
    );
    assert_eq!(replay.generation_batch_id, first.generation_batch_id);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 1);
    assert_eq!(count_table("proposals", ws_id).await?, 1);
    Ok(())
}

#[laravel::test]
async fn mixed_foreign_and_self_rule_overlaps_still_replay_same_generation(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-mixed-self-replay").await?;
    let account_id = expense_account_id(ws_id).await?;
    let first_item = create_item(ws_id, user_id, "mixed-self-a").await?;
    let second_item = create_item(ws_id, user_id, "mixed-self-b").await?;
    create_enabled_rule(ws_id, user_id, "mixed-self-rule", category_ast(account_id)).await?;

    let first = generate(ws_id, user_id, vec![first_item], true, "gen-mixed-self-first").await?;
    assert_eq!(first.generated_proposals.len(), 1);
    let widened = generate(
        ws_id,
        user_id,
        vec![first_item, second_item],
        true,
        "gen-mixed-self-widened",
    )
    .await?;
    assert_eq!(widened.generated_proposals.len(), 1);
    assert_eq!(widened.generated_proposals[0].ingestion_item_id, second_item);
    assert_eq!(widened.overlap_conflicts.len(), 1);
    assert_eq!(widened.overlap_conflicts[0].ingestion_item_id, first_item);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 2);

    let replay = generate(
        ws_id,
        user_id,
        vec![first_item, second_item],
        true,
        "gen-mixed-self-replay",
    )
    .await?;
    assert!(
        replay.idempotent_replay,
        "self-generated overlaps must be recognized even when foreign rule-generated overlaps coexist"
    );
    assert_eq!(replay.generation_batch_id, widened.generation_batch_id);
    assert_eq!(replay.generated_proposals, widened.generated_proposals);
    assert_eq!(replay.overlap_conflicts, widened.overlap_conflicts);
    assert_eq!(count_table("rule_generation_batches", ws_id).await?, 2);
    assert_eq!(count_table("proposals", ws_id).await?, 2);
    Ok(())
}

#[laravel::test]
async fn revising_generated_draft_invalidates_fingerprint_replay(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("rulegen-revise-regen").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "revise-regen-item").await?;
    create_enabled_rule(ws_id, user_id, "revise-regen-rule", category_ast(account_id)).await?;
    let first = generate(ws_id, user_id, vec![item_id], false, "gen-revise-first").await?;
    let proposal_id = first.generated_proposals[0].proposal_id;

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(
            ReviseProposalInput {
                workspace_id: ws_id,
                proposal_id,
                idempotency_key: "manual-revise-generated".into(),
                effects: vec![ProposalEffectInput {
                    ingestion_item_id: item_id,
                    action_family: ProposalActionFamily::AssignCategory,
                    target_account_id: Some(account_id),
                    target_party_id: None,
                    tags: Vec::new(),
                    review_route: None,
                }],
            },
            actor(user_id),
        )
        .await
    })
    .await?;
    let second = generate(ws_id, user_id, vec![item_id], false, "gen-revise-second").await?;
    assert!(
        !second.idempotent_replay,
        "revision of the generated draft must invalidate replay because the original payload version is no longer active"
    );
    assert_eq!(second.generated_proposals.len(), 1);
    assert_ne!(second.generated_proposals[0].proposal_id, proposal_id);
    Ok(())
}

#[laravel::test]
async fn rule_application_writes_exact_provenance_and_replays_without_duplicate(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-basic").await?;
    let (other_ws, other_user) = setup_workspace("ruleapply-other").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item_with_description(
        ws_id,
        user_id,
        "ruleapply-item",
        "Café RENÉ Fuel",
        "café rené fuel",
        "-54.20000000",
    )
    .await?;
    let (_rule_id, version_id) =
        create_enabled_rule(ws_id, user_id, "ruleapply-rule", exact_unicode_amount_ast(account_id)).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let generated = generate(ws_id, user_id, vec![item_id], false, "ruleapply-generate").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "ruleapply-submit",
    )
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    let outcome = approve_submitted(ws_id, user_id, &submitted, "ruleapply-approve").await?;
    assert_eq!(outcome.mode, "synchronous");
    assert_eq!(outcome.status, "applied");
    assert_eq!(outcome.applied_count, 1);
    assert_eq!(review_state(ws_id, item_id).await?, "staging_effect_applied");

    let exact_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications rea
         JOIN rule_proposal_items rpi
           ON rpi.workspace_id = rea.workspace_id AND rpi.id = rea.rule_proposal_item_id
         JOIN rule_evaluations re
           ON re.workspace_id = rea.workspace_id AND re.id = rea.rule_evaluation_id
         JOIN proposal_effect_applications pea
           ON pea.workspace_id = rea.workspace_id AND pea.id = rea.proposal_effect_application_id
         WHERE rea.workspace_id = {ws_id}
           AND rea.rule_version_id = {version_id}
           AND rea.ingestion_item_id = {item_id}
           AND rea.action_family = 'assign_category'
           AND rea.proposal_id = {submitted.proposal_id}
           AND rpi.rule_evaluation_id = rea.rule_evaluation_id
           AND pea.proposal_item_id = rea.proposal_item_id
           AND pea.outcome_status = 'applied'
           AND length(rea.canonical_provenance_sha256) = 64"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        exact_rows, 1,
        "rule application must join exact rule/evaluation/proposal/application provenance"
    );
    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(assigned, Some(account_id));

    let replay = approve_submitted(ws_id, user_id, &submitted, "ruleapply-approve").await?;
    assert!(replay.idempotent_replay);
    let application_count: i64 =
        db::query!("SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
    assert_eq!(
        application_count, 1,
        "idempotent approval replay must not duplicate rule applications"
    );

    #[derive(db::FromRow)]
    struct RuleApplicationFixtureRow {
        rule_proposal_item_id: Uuid,
        rule_evaluation_id: Uuid,
        rule_version_id: Uuid,
        proposal_id: Uuid,
        proposal_item_id: Uuid,
        payload_version_id: Uuid,
        proposal_effect_application_id: Uuid,
    }
    let fixture = db::query!(
        "SELECT rule_proposal_item_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
                payload_version_id, proposal_effect_application_id
         FROM rule_effect_applications WHERE workspace_id = {ws_id} LIMIT 1"
    )
    .select_one_as::<RuleApplicationFixtureRow>()
    .await?
    .expect("rule application fixture");
    let bad_application_id = str::uuid();
    let bad_correlation_id = str::uuid();
    let bad_hash = "f".repeat(64);
    let bad_actor_type = "user";
    let mismatched_insert = db::query!(
        "INSERT INTO rule_effect_applications (
             id, workspace_id, rule_proposal_item_id, rule_evaluation_id, rule_version_id,
             proposal_id, proposal_item_id, payload_version_id, proposal_effect_application_id,
             ingestion_item_id, action_family, canonical_provenance_sha256,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {bad_application_id}, {ws_id}, {fixture.rule_proposal_item_id}, {fixture.rule_evaluation_id},
             {fixture.rule_version_id}, {fixture.proposal_id}, {fixture.proposal_item_id}, {fixture.payload_version_id},
             {fixture.proposal_effect_application_id}, {item_id}, 'add_tag', {bad_hash},
             {bad_actor_type}, {user_id}, {bad_correlation_id}
         )"
    )
    .insert()
    .await;
    assert!(
        mismatched_insert
            .unwrap_err()
            .to_string()
            .contains("provenance does not match"),
        "direct SQL must reject application provenance inconsistent with its rule proposal item"
    );

    let direct_update = db::query!("UPDATE rule_effect_applications SET action_family = 'add_tag'")
        .update()
        .await;
    assert!(
        direct_update.is_err(),
        "rule effect applications must be immutable to direct SQL update"
    );
    let direct_delete = db::query!("DELETE FROM rule_effect_applications").update().await;
    assert!(
        direct_delete.is_err(),
        "rule effect applications must be immutable to direct SQL delete"
    );
    let visible_elsewhere: i64 =
        with_workspace_context(other_ws, Some(other_user), WorkspaceRole::Owner, async move |_ctx| {
            db::query!("SELECT COUNT(*) FROM rule_effect_applications")
                .scalar()
                .await?
                .ok_or_else(|| laravel::Error::msg("missing cross-workspace rule application count"))
        })
        .await?;
    assert_eq!(visible_elsewhere, 0, "rule effect applications must be tenant isolated");
    let journal_count: i64 = db::query!("SELECT COUNT(*) FROM journal_headers WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    let statement_line_count: i64 = db::query!("SELECT COUNT(*) FROM statement_lines WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(journal_count, 0);
    assert_eq!(statement_line_count, 0);
    Ok(())
}

#[laravel::test]
async fn multiple_rules_same_family_each_write_exact_application_provenance(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-multiple").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "multiple-item").await?;
    let first = category_ast(account_id);
    let second = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "amount", "op": "lt", "value": "0", "currency": "PHP"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    });
    let (_first_rule, first_version) = create_enabled_rule(ws_id, user_id, "multiple-first", first).await?;
    let (_second_rule, second_version) = create_enabled_rule(ws_id, user_id, "multiple-second", second).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let generated = generate(ws_id, user_id, vec![item_id], false, "multiple-generate").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "multiple-submit",
    )
    .await?;
    let outcome = approve_submitted(ws_id, user_id, &submitted, "multiple-approve").await?;
    assert_eq!(outcome.applied_count, 1);
    let rows: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id} AND action_family = 'assign_category'
           AND rule_version_id IN ({first_version}, {second_version})"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        rows, 2,
        "each contributing rule version must have one immutable application record"
    );
    let distinct_applications: i64 = db::query!(
        "SELECT COUNT(DISTINCT proposal_effect_application_id) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(distinct_applications, 1);
    Ok(())
}

#[laravel::test]
async fn route_review_application_honors_exact_target_and_records_rule_application(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-route").await?;
    let item_id = create_item(ws_id, user_id, "route-item").await?;
    let ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "route_review", "target_review_state": "needs_review"}],
    });
    create_enabled_rule(ws_id, user_id, "route-rule", ast).await?;

    let generated = generate(ws_id, user_id, vec![item_id], false, "route-generate").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "route-submit",
    )
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "unreviewed");
    let outcome = approve_submitted(ws_id, user_id, &submitted, "route-approve").await?;
    assert_eq!(outcome.applied_count, 1);
    assert_eq!(review_state(ws_id, item_id).await?, "needs_review");
    let count: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id} AND action_family = 'route_review'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(count, 1);
    Ok(())
}

#[laravel::test]
async fn invalid_route_review_validation_failure_writes_no_rule_application_and_recomputes_attention(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-invalid-route").await?;
    let item_id = create_item(ws_id, user_id, "invalid-route-item").await?;
    let ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "route_review", "target_review_state": "unreviewed"}],
    });
    create_enabled_rule(ws_id, user_id, "invalid-route-rule", ast).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let generated = generate(ws_id, user_id, vec![item_id], false, "invalid-route-generate").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "invalid-route-submit",
    )
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    let outcome = approve_submitted(ws_id, user_id, &submitted, "invalid-route-approve").await?;
    assert_eq!(outcome.applied_count, 0);
    assert_eq!(outcome.validation_failed_count, 1);
    assert_eq!(review_state(ws_id, item_id).await?, "needs_review");
    let reason: String = db::query!(
        "SELECT outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}"
    )
    .scalar()
    .await?
    .expect("invalid route outcome reason");
    assert_eq!(reason, "invalid_review_transition");
    let count: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(count, 0, "validation failure must not write a rule effect application");
    Ok(())
}

#[laravel::test]
async fn manual_proposals_do_not_write_rule_applications_but_use_same_review_recompute(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-manual").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "manual-item").await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let submitted = create_manual_submitted(
        ws_id,
        user_id,
        "manual-ruleapply",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    let outcome = approve_submitted(ws_id, user_id, &submitted, "manual-approve").await?;
    assert_eq!(outcome.applied_count, 1);
    assert_eq!(review_state(ws_id, item_id).await?, "staging_effect_applied");
    let count: i64 = db::query!("SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id}")
        .scalar()
        .await?
        .unwrap_or(0);
    assert_eq!(
        count, 0,
        "manual unlinked proposals must not write rule application provenance"
    );
    Ok(())
}

#[laravel::test]
async fn overlapping_open_proposals_recompute_review_state_without_duplicate_transitions(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-recompute").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "recompute-item").await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let category = create_manual_submitted(
        ws_id,
        user_id,
        "recompute-category",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let tag = create_manual_submitted(ws_id, user_id, "recompute-tag", vec![tag_effect(item_id, "review-me")]).await?;
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(ws_id, category.proposal_id, actor(user_id), None).await
    })
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(ws_id, tag.proposal_id, actor(user_id), None).await
    })
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "ready");

    let proposal_open_entries: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND item_id = {item_id}
           AND event_type = 'item.review_state_changed' AND next_state = 'proposal_open'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        proposal_open_entries, 1,
        "overlapping submissions must not spam duplicate proposal_open transitions"
    );
    Ok(())
}

#[laravel::test]
async fn overlapping_open_proposals_do_not_bounce_review_state_during_application(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-overlap-apply").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "overlap-apply-item").await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let category = create_manual_submitted(
        ws_id,
        user_id,
        "overlap-apply-category",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let tag = create_manual_submitted(
        ws_id,
        user_id,
        "overlap-apply-tag",
        vec![tag_effect(item_id, "overlap-tag")],
    )
    .await?;

    let category_outcome = approve_submitted(ws_id, user_id, &category, "overlap-apply-category-approve").await?;
    assert_eq!(category_outcome.applied_count, 1);
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    let staging_entries_after_first: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND item_id = {item_id}
           AND event_type = 'item.review_state_changed' AND next_state = 'staging_effect_applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        staging_entries_after_first, 0,
        "an overlapping open proposal must keep the row proposal_open"
    );

    let tag_approval = approve_submitted(ws_id, user_id, &tag, "overlap-apply-tag-approve").await;
    assert!(
        tag_approval
            .unwrap_err()
            .to_string()
            .contains("proposal_stale_base_state"),
        "the overlapping proposal must fail closed after the independent staging assignment changed"
    );
    assert_eq!(review_state(ws_id, item_id).await?, "proposal_open");
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::cancel_before_approval(ws_id, tag.proposal_id, actor(user_id), None).await
    })
    .await?;
    assert_eq!(review_state(ws_id, item_id).await?, "staging_effect_applied");
    let proposal_open_entries: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND item_id = {item_id}
           AND event_type = 'item.review_state_changed' AND next_state = 'proposal_open'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    let staging_entries: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_events
         WHERE workspace_id = {ws_id} AND item_id = {item_id}
           AND event_type = 'item.review_state_changed' AND next_state = 'staging_effect_applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(proposal_open_entries, 1);
    assert_eq!(
        staging_entries, 1,
        "the row must transition exactly once after the final open proposal closes"
    );
    Ok(())
}

#[laravel::test]
async fn async_rule_linked_application_writes_records_across_resumable_chunks(
    _app: Application,
) -> laravel::Result<()> {
    let _queue = queue::fake();
    let (ws_id, user_id) = setup_workspace("ruleapply-async").await?;
    let account_id = expense_account_id(ws_id).await?;
    let (rule_id, version_id) = create_enabled_rule(ws_id, user_id, "async-rule", category_ast(account_id)).await?;
    let mut item_ids = Vec::new();
    for index in 0..101 {
        item_ids.push(create_item(ws_id, user_id, &format!("async-item-{index}")).await?);
    }
    for item_id in &item_ids {
        transition_review_ready(ws_id, user_id, *item_id).await?;
    }

    let mut evaluation_ids = Vec::new();
    for (index, item_id) in item_ids.iter().copied().enumerate() {
        let evaluation_id = str::uuid();
        let input_json = json!({"fixture_index": index, "schema_version": 1});
        let input_hash = format!("{:064x}", index + 1);
        let output_json = json!({"matched": true});
        db::query!(
            "INSERT INTO rule_evaluations (
                 id, workspace_id, simulation_id, rule_version_id, ingestion_item_id,
                 outcome, output_json, schema_version, evaluator_version, normalizer_version,
                 evaluation_input_json, evaluation_input_sha256
             ) VALUES (
                 {evaluation_id}, {ws_id}, NULL, {version_id}, {item_id},
                 'match', {output_json}, 1, 1, 1, {input_json}, {input_hash}
             )"
        )
        .insert()
        .await?;
        evaluation_ids.push((item_id, evaluation_id));
    }

    let effects = item_ids
        .iter()
        .copied()
        .map(|item_id| category_effect(item_id, account_id))
        .collect::<Vec<_>>();
    let submitted = create_manual_submitted(ws_id, user_id, "async-rule-linked", effects).await?;
    let proposal_id = submitted.proposal_id;
    let payload_version_id = submitted.payload_version_id;
    for (item_id, evaluation_id) in evaluation_ids {
        let proposal_item_id: Uuid = db::query!(
            "SELECT id FROM proposal_items
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND ingestion_item_id = {item_id}
               AND action_family = 'assign_category'"
        )
        .scalar()
        .await?
        .expect("manual proposal item for async link");
        let link_id = str::uuid();
        let intended_diff = json!({"target_account_id": account_id});
        let provenance_hash = format!("{:064x}", 1000 + item_ids.iter().position(|id| *id == item_id).unwrap());
        let actor_type = "user";
        let correlation_id = str::uuid();
        db::query!(
            "INSERT INTO rule_proposal_items (
                 id, workspace_id, rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
                 payload_version_id, ingestion_item_id, action_family, intended_diff_json,
                 canonical_provenance_sha256, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {link_id}, {ws_id}, {evaluation_id}, {version_id}, {proposal_id}, {proposal_item_id},
                 {payload_version_id}, {item_id}, 'assign_category', {intended_diff},
                 {provenance_hash}, {actor_type}, {user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
    }

    let outcome = approve_submitted(ws_id, user_id, &submitted, "async-rule-approve").await?;
    assert_eq!(outcome.mode, "asynchronous");
    assert_eq!(outcome.status, "applying");
    transition_rule(
        ws_id,
        user_id,
        rule_id,
        BusinessRuleStatus::Disabled,
        "async-rule-disable",
    )
    .await?;
    let apply_token = outcome.apply_token.expect("async apply token");
    let worker_id = str::uuid();
    let mut iterations = 0;
    loop {
        iterations += 1;
        let chunk = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            ProposalService::apply_next_chunk(ws_id, proposal_id, apply_token, worker_id, 1).await
        })
        .await?;
        if chunk.complete {
            break;
        }
        assert!(iterations < 10, "async application did not converge");
    }
    assert!(iterations >= 2, "101 rows must require multiple deterministic chunks");

    let rule_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND rule_version_id = {version_id} AND action_family = 'assign_category'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(rule_applications, 101);
    let applied_pea: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND outcome_status = 'applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(applied_pea, 101);
    let staging_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_items
         WHERE workspace_id = {ws_id} AND review_state = 'staging_effect_applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(staging_rows, 101);
    let proposal_status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {proposal_id}")
            .scalar()
            .await?
            .expect("async proposal status");
    assert_eq!(proposal_status, "applied");
    Ok(())
}

#[laravel::test]
async fn unselected_rule_items_do_not_write_rule_effect_applications(_app: Application) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-unselected").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "unselected-item").await?;
    let ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [
            {"family": "assign_category", "target_account_id": account_id},
            {"family": "add_tag", "tags": ["unselected-tag"]}
        ],
    });
    create_enabled_rule(ws_id, user_id, "unselected-rule", ast).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let generated = generate(ws_id, user_id, vec![item_id], false, "unselected-generate").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "unselected-submit",
    )
    .await?;
    let rows: Vec<(Uuid, String)> = db::query!(
        "SELECT id, action_family FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
         ORDER BY action_family"
    )
    .select()
    .await?
    .into_iter()
    .map(|row| {
        let id: Uuid = row.try_get("id")?;
        let action_family: String = row.try_get("action_family")?;
        Ok((id, action_family))
    })
    .collect::<laravel::Result<Vec<_>>>()?;
    let selected = rows
        .iter()
        .filter(|(_, family)| family == "assign_category")
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    let input = ApprovalRequestInput {
        workspace_id: ws_id,
        proposal_id: submitted.proposal_id,
        payload_version_id: submitted.payload_version_id,
        payload_sha256: submitted.payload_sha256.clone(),
        base_state_sha256: submitted.base_state_sha256.clone(),
        nonce: submitted.nonce.expect("submitted nonce"),
        selected_proposal_item_ids: selected,
        idempotency_key: "unselected-approve".into(),
    };
    let outcome = with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::approve(ws_id, input, actor(user_id)).await
    })
    .await?;
    assert_eq!(outcome.applied_count, 1);
    assert_eq!(outcome.not_selected_count, 1);
    let families: Vec<String> = db::query!(
        "SELECT action_family FROM rule_effect_applications
         WHERE workspace_id = {ws_id} ORDER BY action_family"
    )
    .select_as()
    .await?;
    assert_eq!(families, vec!["assign_category"]);
    Ok(())
}

#[laravel::test]
async fn prior_rule_application_is_not_reapplied_after_later_manual_assignment_change(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-no-reapply").await?;
    let account_id = expense_account_id(ws_id).await?;
    let replacement_account_id = custom_account_id(ws_id, "6299", "Manual replacement").await?;
    let item_id = create_item(ws_id, user_id, "no-reapply-item").await?;
    create_enabled_rule(ws_id, user_id, "no-reapply-rule", category_ast(account_id)).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let first = generate(ws_id, user_id, vec![item_id], false, "no-reapply-first-generation").await?;
    let first = &first.generated_proposals[0];
    let first_submitted = submit_generated(
        ws_id,
        user_id,
        first.proposal_id,
        first.payload_sha256.clone(),
        first.base_state_sha256.clone(),
        "no-reapply-first-submit",
    )
    .await?;
    let first_outcome = approve_submitted(ws_id, user_id, &first_submitted, "no-reapply-first-approve").await?;
    assert_eq!(first_outcome.applied_count, 1);

    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_item_staging_assignments
             SET assigned_account_id = {replacement_account_id}, assignment_version = assignment_version + 1, updated_at = now()
             WHERE workspace_id = {ws_id} AND item_id = {item_id}"
        )
        .update()
        .await
    })
    .await?;
    let second = generate(ws_id, user_id, vec![item_id], false, "no-reapply-second-generation").await?;
    assert_eq!(
        second.generated_proposals.len(),
        1,
        "changed manual state should generate a new proposal"
    );
    let second = &second.generated_proposals[0];
    let second_submitted = submit_generated(
        ws_id,
        user_id,
        second.proposal_id,
        second.payload_sha256.clone(),
        second.base_state_sha256.clone(),
        "no-reapply-second-submit",
    )
    .await?;
    let second_outcome = approve_submitted(ws_id, user_id, &second_submitted, "no-reapply-second-approve").await?;
    assert_eq!(second_outcome.applied_count, 0);
    assert_eq!(second_outcome.skipped_already_applied_count, 0);
    assert_eq!(second_outcome.validation_failed_count, 1);

    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(
        assigned,
        Some(replacement_account_id),
        "the prior rule application must not physically reapply"
    );
    let rule_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(rule_applications, 1);
    let reason: String = db::query!(
        "SELECT outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {second_submitted.proposal_id}"
    )
    .scalar()
    .await?
    .expect("second proposal outcome reason");
    assert_eq!(reason, "rule_effect_reapplication_forbidden");
    Ok(())
}

#[laravel::test]
async fn partially_applied_mixed_rule_provenance_applies_only_unapplied_versions(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-mixed-partial").await?;
    let account_id = expense_account_id(ws_id).await?;
    let replacement_account_id = custom_account_id(ws_id, "6298", "Mixed manual replacement").await?;
    let item_id = create_item(ws_id, user_id, "mixed-partial-item").await?;
    create_enabled_rule(ws_id, user_id, "mixed-partial-first", category_ast(account_id)).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let first = generate(ws_id, user_id, vec![item_id], false, "mixed-partial-first-generation").await?;
    let first = &first.generated_proposals[0];
    let first_submitted = submit_generated(
        ws_id,
        user_id,
        first.proposal_id,
        first.payload_sha256.clone(),
        first.base_state_sha256.clone(),
        "mixed-partial-first-submit",
    )
    .await?;
    approve_submitted(ws_id, user_id, &first_submitted, "mixed-partial-first-approve").await?;

    let second_ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "amount", "op": "lt", "value": "0", "currency": "PHP"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    });
    create_enabled_rule(ws_id, user_id, "mixed-partial-second", second_ast).await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE ingestion_item_staging_assignments
             SET assigned_account_id = {replacement_account_id}, assignment_version = assignment_version + 1, updated_at = now()
             WHERE workspace_id = {ws_id} AND item_id = {item_id}"
        )
        .update()
        .await
    })
    .await?;

    let second = generate(ws_id, user_id, vec![item_id], false, "mixed-partial-second-generation").await?;
    assert_eq!(second.generated_proposals.len(), 1);
    let second = &second.generated_proposals[0];
    let linked_versions: i64 = db::query!(
        "SELECT COUNT(DISTINCT rule_version_id) FROM rule_proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {second.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        linked_versions, 2,
        "fixture must link both the previously applied and new rule versions"
    );
    let second_submitted = submit_generated(
        ws_id,
        user_id,
        second.proposal_id,
        second.payload_sha256.clone(),
        second.base_state_sha256.clone(),
        "mixed-partial-second-submit",
    )
    .await?;
    let outcome = approve_submitted(ws_id, user_id, &second_submitted, "mixed-partial-second-approve").await?;
    assert_eq!(outcome.applied_count, 1);
    assert_eq!(outcome.validation_failed_count, 0);
    let assigned: Option<Uuid> = db::query!(
        "SELECT assigned_account_id FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?;
    assert_eq!(
        assigned,
        Some(account_id),
        "the unapplied compatible rule may refine the staged assignment"
    );
    let applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        applications, 2,
        "the new rule version is recorded without duplicating the prior version"
    );
    let first_proposal_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}
           AND proposal_id = {first_submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(first_proposal_applications, 1);
    let second_proposal_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}
           AND proposal_id = {second_submitted.proposal_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(
        second_proposal_applications, 1,
        "only the previously unapplied rule version may be linked to the new physical application"
    );
    Ok(())
}

#[laravel::test]
async fn rejected_rows_fail_closed_without_staging_or_rule_application_records(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("ruleapply-rejected").await?;
    let account_id = expense_account_id(ws_id).await?;
    let party_id = str::uuid();
    db::query!(
        "INSERT INTO parties (id, workspace_id, name, party_type)
         VALUES ({party_id}, {ws_id}, 'Rejected Vendor', 'vendor')"
    )
    .insert()
    .await?;
    let item_id = create_item(ws_id, user_id, "rejected-item").await?;
    let combined_ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [
            {"family": "assign_category", "target_account_id": account_id},
            {"family": "assign_party", "target_party_id": party_id},
            {"family": "add_tag", "tags": ["rejected-tag"]}
        ],
    });
    create_enabled_rule(ws_id, user_id, "rejected-combined-rule", combined_ast).await?;
    transition_review_ready(ws_id, user_id, item_id).await?;

    let generated = generate(ws_id, user_id, vec![item_id], false, "rejected-generation").await?;
    let generated = &generated.generated_proposals[0];
    let submitted = submit_generated(
        ws_id,
        user_id,
        generated.proposal_id,
        generated.payload_sha256.clone(),
        generated.base_state_sha256.clone(),
        "rejected-submit",
    )
    .await?;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        IngestionService::transition_review_state(
            ws_id,
            item_id,
            ReviewState::Rejected,
            actor(user_id),
            Some("explicit user rejection".into()),
        )
        .await
    })
    .await?;

    let outcome = approve_submitted(ws_id, user_id, &submitted, "rejected-approve").await?;
    assert_eq!(outcome.applied_count, 0);
    assert_eq!(outcome.skipped_already_applied_count, 0);
    assert_eq!(outcome.validation_failed_count, 3);
    assert_eq!(review_state(ws_id, item_id).await?, "rejected");

    let reasons: Vec<String> = db::query!(
        "SELECT outcome_reason FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {submitted.proposal_id}
         ORDER BY action_family"
    )
    .select_as()
    .await?;
    assert_eq!(reasons, vec!["review_state_rejected"; 3]);

    let assignment: Option<(Option<Uuid>, Option<Uuid>, Value)> = db::query!(
        "SELECT assigned_account_id, assigned_party_id, tags
         FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .select_one_as()
    .await?;
    assert!(
        assignment.is_none()
            || assignment.as_ref().is_some_and(|(account, party, tags)| {
                account.is_none() && party.is_none() && tags.as_array().is_some_and(Vec::is_empty)
            }),
        "rejected rows must receive no category, party, or tag effect"
    );
    let rule_applications: i64 = db::query!(
        "SELECT COUNT(*) FROM rule_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(rule_applications, 0);
    let applied_rows: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id} AND outcome_status = 'applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(applied_rows, 0);
    Ok(())
}

async fn item_review_and_version(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<(String, i32)> {
    db::query!(
        "SELECT review_state, version FROM ingestion_items
         WHERE workspace_id = {workspace_id} AND id = {item_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("missing ingestion item review fixture"))
}

#[laravel::test]
async fn legacy_v1_draft_submission_fails_closed_without_review_or_item_mutation(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("legacy-v1-draft").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "legacy-draft-item").await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let (pre_review_state, pre_version) = item_review_and_version(ws_id, item_id).await?;
    let created = create_manual_draft(
        ws_id,
        user_id,
        "legacy-draft-proposal",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let (_legacy_payload_version_id, payload_hash, base_hash) = materialize_legacy_v1_payload(
        ws_id,
        user_id,
        created.proposal_id,
        created.payload_version_id,
        &pre_review_state,
        pre_version,
    )
    .await?;

    let result = submit_generated(
        ws_id,
        user_id,
        created.proposal_id,
        payload_hash,
        base_hash,
        "legacy-draft-submit",
    )
    .await;
    let Err(error) = result else {
        return Err(laravel::Error::msg("legacy v1 draft submission unexpectedly succeeded"));
    };
    assert!(
        error.to_string().contains("books.proposal.base_state.v1"),
        "unexpected error: {error}"
    );
    let (current_review_state, current_version) = item_review_and_version(ws_id, item_id).await?;
    assert_eq!(current_review_state, pre_review_state);
    assert_eq!(current_version, pre_version);
    let open_items: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_items
         WHERE workspace_id = {ws_id} AND proposal_id = {created.proposal_id} AND open_status IS NOT NULL"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(open_items, 0);
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {created.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(status, "draft");
    Ok(())
}

#[laravel::test]
async fn already_pending_legacy_v1_proposal_approval_fails_closed_without_application(
    _app: Application,
) -> laravel::Result<()> {
    let (ws_id, user_id) = setup_workspace("legacy-v1-pending").await?;
    let account_id = expense_account_id(ws_id).await?;
    let item_id = create_item(ws_id, user_id, "legacy-pending-item").await?;
    transition_review_ready(ws_id, user_id, item_id).await?;
    let (pre_review_state, pre_version) = item_review_and_version(ws_id, item_id).await?;
    let mut pending = create_manual_draft(
        ws_id,
        user_id,
        "legacy-pending-proposal",
        vec![category_effect(item_id, account_id)],
    )
    .await?;
    let (legacy_payload_version_id, payload_hash, base_hash) = materialize_legacy_v1_payload(
        ws_id,
        user_id,
        pending.proposal_id,
        pending.payload_version_id,
        &pre_review_state,
        pre_version,
    )
    .await?;
    let nonce = str::uuid();
    let proposal_id = pending.proposal_id;
    with_workspace_context(ws_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "UPDATE proposals
             SET status = 'pending_review', nonce = {nonce}, expires_at = now() + interval '1 hour',
                 submitted_at = now(), updated_at = now()
             WHERE workspace_id = {ws_id} AND id = {proposal_id}"
        )
        .update()
        .await?;
        db::query!(
            "UPDATE proposal_items
             SET open_status = 'pending_review', updated_at = now()
             WHERE workspace_id = {ws_id} AND proposal_id = {proposal_id} AND payload_version_id = {legacy_payload_version_id}"
        )
        .update()
        .await?;
        Ok(())
    })
    .await?;
    pending.payload_version_id = legacy_payload_version_id;
    pending.payload_sha256 = payload_hash;
    pending.base_state_sha256 = base_hash;
    pending.nonce = Some(nonce);

    let result = approve_submitted(ws_id, user_id, &pending, "legacy-pending-approve").await;
    let Err(error) = result else {
        return Err(laravel::Error::msg("legacy v1 approval unexpectedly succeeded"));
    };
    assert!(
        error.to_string().contains("books.proposal.base_state.v1"),
        "unexpected error: {error}"
    );
    assert_eq!(review_state(ws_id, item_id).await?, "ready");
    let assignment_count: i64 = db::query!(
        "SELECT COUNT(*) FROM ingestion_item_staging_assignments
         WHERE workspace_id = {ws_id} AND item_id = {item_id}"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(assignment_count, 0);
    let applied_count: i64 = db::query!(
        "SELECT COUNT(*) FROM proposal_effect_applications
         WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id} AND outcome_status = 'applied'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    assert_eq!(applied_count, 0);
    let status: String =
        db::query!("SELECT status FROM proposals WHERE workspace_id = {ws_id} AND id = {pending.proposal_id}")
            .scalar()
            .await?
            .expect("proposal status");
    assert_eq!(status, "pending_review");
    Ok(())
}
