use app::business_rules::{BusinessRuleService, BusinessRuleStatus, NewBusinessRuleInput, TransitionBusinessRuleInput};
use app::ingestion::IngestionActor;
use app::models::{User, WorkspaceRole};
use app::proposals::{
    NewProposalInput, ProposalActionFamily, ProposalEffectInput, ProposalOperationOutcome, ProposalService,
    ReviseProposalInput, SubmitProposalInput,
};
use app::rule_proposals::{GenerateRuleProposalsInput, RuleProposalService};
use app::rules::RuleOrigin;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn create_user(email: &str, name: &str) -> User {
    let password = Password::from("ProposalBridge!2026");
    create!(User {
        name,
        email,
        password: &password,
    })
    .await
    .expect("create user")
}

async fn create_workspace(app: &Application, owner: &User, name: &str, slug: &str) -> Uuid {
    let response = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": name,
            "slug": slug,
            "functional_currency": "PHP",
            "timezone": "Asia/Manila",
            "coa_preset": "philippines_smb",
        }))
        .await;
    response.assert_status(201);
    response.json()["workspace"]["id"]
        .as_str()
        .expect("workspace id")
        .parse()
        .expect("uuid")
}

async fn add_member(workspace_id: Uuid, user_id: i64, role: WorkspaceRole) {
    let id = str::uuid();
    let role = role.as_str().to_string();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({id}, {workspace_id}, {user_id}, {role})"
    )
    .insert()
    .await
    .expect("add workspace member");
}

async fn stage_two_items(app: &Application, owner: &User, slug: &str, key: &str) -> Vec<Value> {
    let csv = concat!(
        "date,description,amount,reference,payee,currency,external_line_id\n",
        "2026-12-01,HILLTOP FUEL,-54.20,REF-1,Hilltop,PHP,line-1\n",
        "2026-12-02,HILLTOP FUEL,-55.20,REF-2,Hilltop,PHP,line-2\n"
    );
    let upload = app
        .post(format!("/w/{slug}/ingestion/uploads"))
        .acting_as(owner)
        .json(json!({
            "ingestion_idempotency_key": key,
            "filename": "approvals.csv",
            "csv_content": csv,
            "date_format": "YYYY-MM-DD",
        }))
        .await;
    upload.assert_status(201);
    let envelope_id = upload.json()["upload"]["envelope_id"]
        .as_str()
        .expect("envelope id")
        .to_string();
    let items = app
        .get(format!("/w/{slug}/ingestion/items?envelope_id={envelope_id}"))
        .acting_as(owner)
        .await;
    items.assert_status(200);
    items.json()["items"].as_array().expect("items").clone()
}

async fn expense_account_id(workspace_id: Uuid, user_id: i64) -> Uuid {
    with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        db::query!(
            "SELECT id FROM accounts
             WHERE workspace_id = {workspace_id} AND account_type = 'expense'
             ORDER BY account_number ASC LIMIT 1"
        )
        .scalar()
        .await?
        .ok_or_else(|| laravel::Error::msg("missing expense account"))
    })
    .await
    .expect("expense account")
}

fn actor(user_id: i64) -> IngestionActor {
    IngestionActor::user(user_id, str::uuid())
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
        tags: vec![tag.to_string()],
        review_route: None,
    }
}

async fn create_submitted(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    effects: Vec<ProposalEffectInput>,
) -> laravel::Result<(ProposalOperationOutcome, ProposalOperationOutcome)> {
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

fn approval_payload(submitted: &ProposalOperationOutcome, selected: Vec<String>, key: &str) -> Value {
    json!({
        "payload_version_id": submitted.payload_version_id,
        "payload_sha256": submitted.payload_sha256,
        "base_state_sha256": submitted.base_state_sha256,
        "nonce": submitted.nonce,
        "selected_proposal_item_ids": selected,
        "idempotency_key": key,
    })
}

async fn setup_pending_proposal(
    app: &Application,
    owner: &User,
    slug: &str,
    key: &str,
) -> (Uuid, ProposalOperationOutcome, Vec<Value>) {
    let ws_id = create_workspace(app, owner, "Proposal Bridge Co", slug).await;
    let items = stage_two_items(app, owner, slug, &format!("{key}-upload")).await;
    let account_id = expense_account_id(ws_id, owner.id as i64).await;
    let first_item: Uuid = items[0]["id"].as_str().expect("first item").parse().expect("uuid");
    let second_item: Uuid = items[1]["id"].as_str().expect("second item").parse().expect("uuid");
    let (_, submitted) = create_submitted(
        ws_id,
        owner.id as i64,
        key,
        vec![
            category_effect(first_item, account_id),
            category_effect(second_item, account_id),
        ],
    )
    .await
    .expect("create submitted proposal");
    (ws_id, submitted, items)
}

fn rule_category_ast(account_id: Uuid) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    })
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

async fn create_enabled_named_rule(
    workspace_id: Uuid,
    user_id: i64,
    key: &str,
    name: &str,
    ast: Value,
) -> laravel::Result<(Uuid, Uuid)> {
    let input = NewBusinessRuleInput {
        workspace_id,
        owner_user_id: Some(user_id),
        origin: RuleOrigin::Workspace,
        priority: 0,
        initial_status: BusinessRuleStatus::Draft,
        ast,
        provenance_summary: json!({"name": name, "surface": "test_rule_editor"}),
        agent_provenance: None,
        idempotency_key: key.into(),
    };
    let created = with_workspace_context(workspace_id, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        BusinessRuleService::create(input, actor(user_id), WorkspaceRole::Owner).await
    })
    .await?;
    for (target, suffix) in [
        (BusinessRuleStatus::PendingApproval, "submit"),
        (BusinessRuleStatus::Approved, "approve"),
        (BusinessRuleStatus::Enabled, "enable"),
    ] {
        transition_rule(
            workspace_id,
            user_id,
            created.rule_id,
            target,
            &format!("{key}-{suffix}"),
        )
        .await?;
    }
    Ok((created.rule_id, created.version_id))
}

#[laravel::test]
async fn proposal_detail_exposes_rule_generation_and_application_provenance(app: Application) {
    let owner = create_user("rule-provenance-owner@example.com", "Rule Provenance Owner").await;
    let viewer = create_user("rule-provenance-viewer@example.com", "Rule Provenance Viewer").await;
    let ws_id = create_workspace(&app, &owner, "Rule Provenance Co", "rule-provenance").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let items = stage_two_items(&app, &owner, "rule-provenance", "rule-provenance-upload").await;
    let item_id: Uuid = items[0]["id"].as_str().expect("item id").parse().expect("uuid");
    let account_id = expense_account_id(ws_id, owner.id as i64).await;
    let (first_rule_id, first_rule_version_id) = create_enabled_named_rule(
        ws_id,
        owner.id as i64,
        "rule-provenance-rule",
        "Fuel outflow category",
        rule_category_ast(account_id),
    )
    .await
    .expect("enabled first rule");
    let second_ast = json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "amount", "op": "lt", "value": "0", "currency": "PHP"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    });
    let (second_rule_id, second_rule_version_id) = create_enabled_named_rule(
        ws_id,
        owner.id as i64,
        "rule-provenance-second-rule",
        "Negative outflow category",
        second_ast,
    )
    .await
    .expect("enabled second rule");

    let generated = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        RuleProposalService::generate(
            GenerateRuleProposalsInput {
                workspace_id: ws_id,
                ingestion_item_ids: vec![item_id],
                rule_version_ids: None,
                submit_for_review: true,
                idempotency_key: "rule-provenance-generation".into(),
            },
            actor(owner.id as i64),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await
    .expect("generate rule proposal");
    let generated_proposal = generated.generated_proposals.first().expect("generated proposal");
    let proposal_id = generated_proposal.proposal_id;

    let before_link_count: i64 = db::query!("SELECT COUNT(*) FROM rule_proposal_items WHERE workspace_id = {ws_id}")
        .scalar()
        .await
        .expect("rule link count")
        .unwrap_or(0);
    let before_application_count: i64 =
        db::query!("SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id}")
            .scalar()
            .await
            .expect("rule application count")
            .unwrap_or(0);
    let detail = app
        .get(format!("/w/rule-provenance/proposals/{proposal_id}"))
        .acting_as(&viewer)
        .await;
    detail.assert_status(200);
    let body = detail.json().clone();
    let batch = body["rule_generation_batch"].clone();
    assert_eq!(batch["id"], generated.generation_batch_id.to_string());
    assert_eq!(
        batch["generation_fingerprint_sha256"],
        generated.generation_fingerprint_sha256
    );
    let provenance = body["rule_provenance"].as_array().expect("rule provenance").clone();
    assert_eq!(provenance.len(), 2);
    let first_link = provenance
        .iter()
        .find(|link| link["rule_id"] == first_rule_id.to_string())
        .expect("first rule provenance")
        .clone();
    let second_link = provenance
        .iter()
        .find(|link| link["rule_id"] == second_rule_id.to_string())
        .expect("second rule provenance")
        .clone();
    assert_eq!(first_link["rule_name"], "Fuel outflow category");
    assert_eq!(second_link["rule_name"], "Negative outflow category");
    assert_eq!(first_link["rule_version_id"], first_rule_version_id.to_string());
    assert_eq!(second_link["rule_version_id"], second_rule_version_id.to_string());
    for link in [&first_link, &second_link] {
        assert_eq!(link["rule_status"], "enabled");
        assert_eq!(link["rule_origin"], "workspace");
        assert_eq!(link["payload_version_id"], body["payload_version"]["id"]);
        assert_eq!(link["rule_version_number"], 1);
        assert_eq!(link["rule_canonical_sha256"].as_str().expect("hash").len(), 64);
        assert_eq!(link["evaluation_outcome"], "match");
        assert_eq!(link["evaluation_input_sha256"].as_str().expect("input hash").len(), 64);
        assert_eq!(
            link["canonical_provenance_sha256"].as_str().expect("prov hash").len(),
            64
        );
        assert_eq!(link["rule_effect_application_id"], Value::Null);
        assert_eq!(link["application_created_at"], Value::Null);
        assert!(link.get("intended_diff_json").is_none());
    }

    let after_read_link_count: i64 =
        db::query!("SELECT COUNT(*) FROM rule_proposal_items WHERE workspace_id = {ws_id}")
            .scalar()
            .await
            .expect("rule link count after read")
            .unwrap_or(0);
    let after_read_application_count: i64 =
        db::query!("SELECT COUNT(*) FROM rule_effect_applications WHERE workspace_id = {ws_id}")
            .scalar()
            .await
            .expect("rule application count after read")
            .unwrap_or(0);
    assert_eq!(before_link_count, after_read_link_count);
    assert_eq!(before_application_count, after_read_application_count);

    let other_slug = "rule-provenance-other";
    create_workspace(&app, &owner, "Rule Provenance Other", other_slug).await;
    let cross = app
        .get(format!("/w/{other_slug}/proposals/{proposal_id}"))
        .acting_as(&owner)
        .await;
    cross.assert_status(404);

    let rows = body["items"].as_array().expect("items").clone();
    assert_eq!(rows.len(), 1);
    let selected = vec![rows[0]["proposal_item_id"].as_str().expect("selected").to_string()];
    let nonce = body["proposal"]["nonce"].as_str().expect("nonce").to_string();
    let approved = app
        .post(format!("/w/rule-provenance/proposals/{proposal_id}/approve"))
        .acting_as(&owner)
        .json(json!({
            "payload_version_id": body["payload_version"]["id"],
            "payload_sha256": body["payload_version"]["payload_sha256"],
            "base_state_sha256": body["payload_version"]["base_state_sha256"],
            "nonce": nonce,
            "selected_proposal_item_ids": selected,
            "idempotency_key": "rule-provenance-approve",
        }))
        .await;
    approved.assert_status(200);
    assert_eq!(approved.json()["outcome"]["applied_count"], 1);

    let after = app
        .get(format!("/w/rule-provenance/proposals/{proposal_id}"))
        .acting_as(&owner)
        .await;
    after.assert_status(200);
    let after_body = after.json().clone();
    let after_links = after_body["rule_provenance"]
        .as_array()
        .expect("after provenance")
        .clone();
    assert_eq!(after_links.len(), 2);
    let mut rule_application_ids = after_links
        .iter()
        .map(|link| {
            link["rule_effect_application_id"]
                .as_str()
                .expect("rule application")
                .to_string()
        })
        .collect::<Vec<_>>();
    rule_application_ids.sort();
    rule_application_ids.dedup();
    assert_eq!(rule_application_ids.len(), 2);
    let proposal_application_ids = after_links
        .iter()
        .map(|link| {
            link["proposal_effect_application_id"]
                .as_str()
                .expect("proposal application")
                .to_string()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(proposal_application_ids.len(), 1);
    let proposal_effect_application_id = proposal_application_ids.iter().next().expect("shared application");
    for link in &after_links {
        assert_eq!(link["application_actor_type"], "user");
        assert_eq!(
            link["application_canonical_provenance_sha256"]
                .as_str()
                .expect("application hash")
                .len(),
            64
        );
        assert!(link["application_created_at"].is_string());
    }
    let applications = after_body["applications"].as_array().expect("applications").clone();
    assert!(
        applications
            .iter()
            .any(|application| application["id"] == *proposal_effect_application_id)
    );
    assert!(applications.iter().all(|application| {
        !rule_application_ids.contains(&application["id"].as_str().expect("application id").to_string())
    }));
}

#[laravel::test]
async fn proposal_detail_rule_provenance_is_limited_to_active_payload_version(app: Application) {
    let owner = create_user(
        "rule-provenance-revision-owner@example.com",
        "Revision Provenance Owner",
    )
    .await;
    let ws_id = create_workspace(&app, &owner, "Rule Revision Provenance Co", "rule-revision-provenance").await;
    let items = stage_two_items(&app, &owner, "rule-revision-provenance", "rule-revision-upload").await;
    let item_id: Uuid = items[0]["id"].as_str().expect("item id").parse().expect("uuid");
    let account_id = expense_account_id(ws_id, owner.id as i64).await;
    create_enabled_named_rule(
        ws_id,
        owner.id as i64,
        "rule-revision-rule",
        "Revision fuel outflow category",
        rule_category_ast(account_id),
    )
    .await
    .expect("enabled rule");

    let generated = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        RuleProposalService::generate(
            GenerateRuleProposalsInput {
                workspace_id: ws_id,
                ingestion_item_ids: vec![item_id],
                rule_version_ids: None,
                submit_for_review: false,
                idempotency_key: "rule-revision-generation".into(),
            },
            actor(owner.id as i64),
            WorkspaceRole::Owner,
        )
        .await
    })
    .await
    .expect("generate draft");
    let proposal_id = generated.generated_proposals[0].proposal_id;

    let before = app
        .get(format!("/w/rule-revision-provenance/proposals/{proposal_id}"))
        .acting_as(&owner)
        .await;
    before.assert_status(200);
    assert_eq!(
        before.json()["rule_provenance"]
            .as_array()
            .expect("before provenance")
            .len(),
        1
    );
    assert!(before.json()["rule_generation_batch"].is_object());

    with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(
            ReviseProposalInput {
                workspace_id: ws_id,
                proposal_id,
                idempotency_key: "rule-revision-manual-v2".into(),
                effects: vec![category_effect(item_id, account_id)],
            },
            actor(owner.id as i64),
        )
        .await
    })
    .await
    .expect("revise generated draft");

    let after = app
        .get(format!("/w/rule-revision-provenance/proposals/{proposal_id}"))
        .acting_as(&owner)
        .await;
    after.assert_status(200);
    assert_eq!(
        after.json()["rule_provenance"]
            .as_array()
            .expect("after provenance")
            .len(),
        0
    );
    assert!(after.json()["rule_generation_batch"].is_null());
}

#[laravel::test]
async fn approval_center_reads_enforce_authz_and_workspace_scope(app: Application) {
    let owner = create_user("proposal-owner@example.com", "Proposal Owner").await;
    let viewer = create_user("proposal-viewer@example.com", "Proposal Viewer").await;
    let (ws_id, submitted, _) = setup_pending_proposal(&app, &owner, "proposal-read", "read").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    app.get("/w/proposal-read/proposals").await.assert_status(401);
    app.get("/w/proposal-read/review").await.assert_status(401);

    let owner_page = app.get("/w/proposal-read/review").acting_as(&owner).await;
    owner_page.assert_status(200);
    owner_page
        .assert_inertia()
        .component("Review/Approvals")
        .equals("can_approve", true);

    let viewer_page = app.get("/w/proposal-read/review").acting_as(&viewer).await;
    viewer_page.assert_status(200);
    viewer_page
        .assert_inertia()
        .component("Review/Approvals")
        .equals("can_approve", false);

    let list = app.get("/w/proposal-read/proposals").acting_as(&owner).await;
    list.assert_status(200);
    let proposals = list.json()["proposals"].as_array().expect("proposals").clone();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0]["id"], submitted.proposal_id.to_string());
    assert_eq!(proposals[0]["status"], "pending_review");
    let summaries = list.json()["item_summaries"].as_array().expect("summaries").clone();
    assert_eq!(summaries[0]["item_count"], 2);
    assert_eq!(summaries[0]["action_families"], "assign_category");

    let detail = app
        .get(format!("/w/proposal-read/proposals/{}", submitted.proposal_id))
        .acting_as(&viewer)
        .await;
    detail.assert_status(200);
    let body = detail.json().clone();
    assert_eq!(body["proposal"]["id"], submitted.proposal_id.to_string());
    assert_eq!(body["payload_version"]["payload_sha256"], submitted.payload_sha256);
    let detail_items = body["items"].as_array().expect("detail items").clone();
    assert_eq!(detail_items.len(), 2);
    assert!(detail_items.iter().all(|item| item["base_state"].is_object()));
    assert!(
        detail_items
            .iter()
            .all(|item| item["effect"]["target_account_id"].is_string())
    );
    assert!(body["events"].as_array().expect("events").len() >= 2);
    assert!(!body["accounts"].as_array().expect("accounts").is_empty());
    assert!(body["payload_version"].get("canonical_payload_json").is_none());
    assert_eq!(body["rule_provenance"].as_array().expect("manual provenance").len(), 0);
    assert!(body["rule_generation_batch"].is_null());

    let other_slug = "proposal-other";
    create_workspace(&app, &owner, "Other Co", other_slug).await;
    let cross = app
        .get(format!("/w/{other_slug}/proposals/{}", submitted.proposal_id))
        .acting_as(&owner)
        .await;
    cross.assert_status(404);
}

#[laravel::test]
async fn proposal_list_summaries_use_only_active_revised_payload_version(app: Application) {
    let owner = create_user("proposal-revise-owner@example.com", "Revise Owner").await;
    let ws_id = create_workspace(&app, &owner, "Proposal Revision Co", "proposal-revision").await;
    let items = stage_two_items(&app, &owner, "proposal-revision", "revision-upload").await;
    let account_id = expense_account_id(ws_id, owner.id as i64).await;
    let first_item: Uuid = items[0]["id"].as_str().expect("first item").parse().expect("uuid");
    let second_item: Uuid = items[1]["id"].as_str().expect("second item").parse().expect("uuid");

    let created_input = NewProposalInput {
        workspace_id: ws_id,
        proposal_type: "staged_row_effects".into(),
        idempotency_key: "revision-create".into(),
        effects: vec![category_effect(first_item, account_id)],
        agent_provenance: None,
        rule_version_id: None,
        simulation_id: None,
    };
    let created = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::create_draft(created_input, actor(owner.id as i64)).await
    })
    .await
    .expect("create draft");

    let revised_input = ReviseProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        idempotency_key: "revision-v2".into(),
        effects: vec![
            category_effect(first_item, account_id),
            tag_effect(second_item, "active-v2"),
        ],
    };
    let revised = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::revise_draft(revised_input, actor(owner.id as i64)).await
    })
    .await
    .expect("revise draft");
    assert_eq!(revised.version_number, 2);

    let submit_input = SubmitProposalInput {
        workspace_id: ws_id,
        proposal_id: created.proposal_id,
        expected_payload_sha256: revised.payload_sha256.clone(),
        expected_base_state_sha256: revised.base_state_sha256.clone(),
        idempotency_key: "revision-submit".into(),
    };
    let submitted = with_workspace_context(ws_id, Some(owner.id as i64), WorkspaceRole::Owner, async move |_ctx| {
        ProposalService::submit(submit_input, actor(owner.id as i64)).await
    })
    .await
    .expect("submit revision");

    let list = app.get("/w/proposal-revision/proposals").acting_as(&owner).await;
    list.assert_status(200);
    let summaries = list.json()["item_summaries"].as_array().expect("summaries").clone();
    assert_eq!(summaries.len(), 1);
    let summary = summaries[0].clone();
    assert_eq!(summary["proposal_id"], submitted.proposal_id.to_string());
    assert_eq!(summary["item_count"], 2);
    assert_eq!(summary["action_families"], "add_tag,assign_category");
    assert_eq!(summary["open_item_count"], 2);
    assert_eq!(summary["applied_count"], 0);
    assert_eq!(summary["not_selected_count"], 0);
    assert_eq!(summary["stale_count"], 0);
    assert_eq!(summary["validation_failed_count"], 0);

    let detail = app
        .get(format!("/w/proposal-revision/proposals/{}", submitted.proposal_id))
        .acting_as(&owner)
        .await;
    detail.assert_status(200);
    let rows = detail.json()["items"].as_array().expect("items").clone();
    assert_eq!(rows.len(), 2);
    let selected = vec![rows[0]["proposal_item_id"].as_str().expect("selected").to_string()];
    let approve = app
        .post(format!(
            "/w/proposal-revision/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(approval_payload(&submitted, selected, "revision-approve"))
        .await;
    approve.assert_status(200);

    let after = app.get("/w/proposal-revision/proposals").acting_as(&owner).await;
    after.assert_status(200);
    let after_summary = after.json()["item_summaries"][0].clone();
    assert_eq!(after_summary["item_count"], 2);
    assert_eq!(after_summary["action_families"], "add_tag,assign_category");
    assert_eq!(after_summary["open_item_count"], 0);
    assert_eq!(after_summary["applied_count"], 1);
    assert_eq!(after_summary["not_selected_count"], 1);
    assert_eq!(after_summary["stale_count"], 0);
    assert_eq!(after_summary["validation_failed_count"], 0);
}

#[laravel::test]
async fn approve_endpoint_applies_selected_subset_and_replays_exact_outcome(app: Application) {
    let owner = create_user("proposal-approve-owner@example.com", "Approve Owner").await;
    let viewer = create_user("proposal-approve-viewer@example.com", "Approve Viewer").await;
    let (ws_id, submitted, _) = setup_pending_proposal(&app, &owner, "proposal-approve", "approve").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;

    let detail = app
        .get(format!("/w/proposal-approve/proposals/{}", submitted.proposal_id))
        .acting_as(&owner)
        .await;
    detail.assert_status(200);
    let items = detail.json()["items"].as_array().expect("items").clone();
    let selected = vec![items[0]["proposal_item_id"].as_str().expect("selected id").to_string()];
    let unselected_id = items[1]["proposal_item_id"]
        .as_str()
        .expect("unselected id")
        .to_string();
    let payload = approval_payload(&submitted, selected.clone(), "approve-http");

    let forbidden = app
        .post(format!(
            "/w/proposal-approve/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&viewer)
        .json(payload.clone())
        .await;
    forbidden.assert_status(403);

    let approved = app
        .post(format!(
            "/w/proposal-approve/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(payload.clone())
        .await;
    approved.assert_status(200);
    let outcome = approved.json()["outcome"].clone();
    assert_eq!(outcome["mode"], "synchronous");
    assert_eq!(outcome["status"], "partially_applied");
    assert_eq!(outcome["selected_count"], 1);
    assert_eq!(outcome["applied_count"], 1);
    assert_eq!(outcome["not_selected_count"], 1);
    assert_eq!(outcome["idempotent_replay"], false);

    let replay = app
        .post(format!(
            "/w/proposal-approve/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(payload)
        .await;
    replay.assert_status(200);
    let replayed = replay.json()["outcome"].clone();
    assert_eq!(replayed["idempotent_replay"], true);
    assert_eq!(replayed["status"], outcome["status"]);
    assert_eq!(replayed["applied_count"], outcome["applied_count"]);
    assert_eq!(replayed["not_selected_count"], outcome["not_selected_count"]);

    let after = app
        .get(format!("/w/proposal-approve/proposals/{}", submitted.proposal_id))
        .acting_as(&owner)
        .await;
    after.assert_status(200);
    let rows = after.json()["items"].as_array().expect("after items").clone();
    let selected_row = rows
        .iter()
        .find(|row| row["proposal_item_id"] == selected[0])
        .expect("selected row");
    let unselected_row = rows
        .iter()
        .find(|row| row["proposal_item_id"] == unselected_id)
        .expect("unselected row");
    assert_eq!(selected_row["outcome_status"], "applied");
    assert_eq!(unselected_row["outcome_status"], "not_selected");
    assert_eq!(unselected_row["outcome_reason"], "not_selected");
    assert!(
        !after.json()["applications"]
            .as_array()
            .expect("applications")
            .is_empty()
    );
}

#[laravel::test]
async fn approve_endpoint_validates_selection_and_fencing(app: Application) {
    let owner = create_user("proposal-fencing-owner@example.com", "Fencing Owner").await;
    let (_, submitted, _) = setup_pending_proposal(&app, &owner, "proposal-fencing", "fencing").await;
    let detail = app
        .get(format!("/w/proposal-fencing/proposals/{}", submitted.proposal_id))
        .acting_as(&owner)
        .await;
    let rows = detail.json()["items"].as_array().expect("items").clone();
    let selected = vec![rows[0]["proposal_item_id"].as_str().expect("selected").to_string()];

    let empty_payload = approval_payload(&submitted, vec![], "fencing-empty");
    let empty = app
        .post(format!(
            "/w/proposal-fencing/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(empty_payload)
        .await;
    empty.assert_status(422);

    let mut bad_nonce = approval_payload(&submitted, selected, "fencing-bad-nonce");
    bad_nonce["nonce"] = json!(str::uuid());
    let conflict = app
        .post(format!(
            "/w/proposal-fencing/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(bad_nonce)
        .await;
    conflict.assert_status(409);
    assert_eq!(conflict.json()["code"], "proposal_nonce_mismatch");

    let mut bad_hash = approval_payload(
        &submitted,
        vec![rows[0]["proposal_item_id"].as_str().expect("selected").to_string()],
        "fencing-bad-hash",
    );
    bad_hash["payload_sha256"] = json!("0".repeat(64));
    let stale = app
        .post(format!(
            "/w/proposal-fencing/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(bad_hash)
        .await;
    stale.assert_status(409);
    assert_eq!(stale.json()["code"], "proposal_stale_hash");

    let mut uppercase_hash = approval_payload(
        &submitted,
        vec![rows[0]["proposal_item_id"].as_str().expect("selected").to_string()],
        "fencing-uppercase-hash",
    );
    uppercase_hash["payload_sha256"] = json!("A".repeat(64));
    let invalid = app
        .post(format!(
            "/w/proposal-fencing/proposals/{}/approve",
            submitted.proposal_id
        ))
        .acting_as(&owner)
        .json(uppercase_hash)
        .await;
    invalid.assert_status(422);
}
