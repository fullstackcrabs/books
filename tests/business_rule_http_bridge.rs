use app::models::{User, WorkspaceRole};
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn create_user(email: &str, name: &str) -> User {
    let password = Password::from("RuleBridge!2026");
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

async fn stage_items(app: &Application, owner: &User, slug: &str, key: &str) -> Vec<Value> {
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
            "filename": "rules.csv",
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

async fn expense_account_id(app: &Application, owner: &User, slug: &str) -> String {
    let response = app.get(format!("/w/{slug}/rules")).acting_as(owner).await;
    response.assert_status(200);
    response.json()["accounts"]
        .as_array()
        .expect("accounts")
        .iter()
        .find(|account| account["account_type"] == "expense")
        .expect("expense account")["id"]
        .as_str()
        .expect("account id")
        .to_string()
}

fn category_ast(account_id: &str) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "direction", "op": "eq", "value": "outflow"}]},
        "actions": [{"family": "assign_category", "target_account_id": account_id}],
    })
}

fn tag_ast(tag: &str) -> Value {
    json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field": "description_normalized", "op": "contains_token", "value": "hilltop"}]},
        "actions": [{"family": "add_tag", "tags": [tag]}],
    })
}

fn create_payload(account_id: &str, key: &str) -> Value {
    json!({
        "name": "Fuel outflows",
        "priority": 10,
        "ast": category_ast(account_id),
        "idempotency_key": key,
    })
}

async fn create_rule(app: &Application, owner: &User, slug: &str, account_id: &str, key: &str) -> Value {
    let response = app
        .post(format!("/w/{slug}/rules"))
        .acting_as(owner)
        .json(create_payload(account_id, key))
        .await;
    response.assert_status(201);
    response.json().clone()
}

async fn transition_rule(app: &Application, owner: &User, slug: &str, rule_id: &str, target: &str, key: &str) -> Value {
    let response = app
        .post(format!("/w/{slug}/rules/{rule_id}/transitions"))
        .acting_as(owner)
        .json(json!({
            "target_status": target,
            "reason": null,
            "idempotency_key": key,
        }))
        .await;
    response.assert_status(200);
    response.json().clone()
}

#[laravel::test]
async fn rules_index_detail_and_create_enforce_authz_and_workspace_scope(app: Application) {
    let owner = create_user("rules-owner@example.com", "Rules Owner").await;
    let viewer = create_user("rules-viewer@example.com", "Rules Viewer").await;
    let ws_id = create_workspace(&app, &owner, "Rules Bridge Co", "rules-bridge").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let account_id = expense_account_id(&app, &owner, "rules-bridge").await;

    app.get("/w/rules-bridge/rules").await.assert_status(401);
    let page = app
        .get("/w/rules-bridge/rules")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    page.assert_status(200);
    page.assert_inertia()
        .component("Rules/Index")
        .equals("can_draft", true)
        .equals("can_post", true);
    let viewer_page = app
        .get("/w/rules-bridge/rules")
        .acting_as(&viewer)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .await;
    viewer_page
        .assert_inertia()
        .equals("can_draft", false)
        .equals("can_post", false);

    let viewer_create = app
        .post("/w/rules-bridge/rules")
        .acting_as(&viewer)
        .json(create_payload(&account_id, "viewer-create"))
        .await;
    viewer_create.assert_status(403);

    let created_body = create_rule(&app, &owner, "rules-bridge", &account_id, "create-one").await;
    let rule_id = created_body["rule_id"].as_str().expect("rule id").to_string();
    assert_eq!(created_body["status"], "draft");
    assert_eq!(created_body["version_number"], 1);
    assert!(!created_body["canonical_sha256"].as_str().expect("hash").is_empty());

    let replay = app
        .post("/w/rules-bridge/rules")
        .acting_as(&owner)
        .json(create_payload(&account_id, "create-one"))
        .await;
    replay.assert_status(201);
    assert_eq!(replay.json()["idempotent_replay"], true);

    let conflict = app
        .post("/w/rules-bridge/rules")
        .acting_as(&owner)
        .json(json!({
            "name": "Different rule",
            "priority": 10,
            "ast": category_ast(&account_id),
            "idempotency_key": "create-one",
        }))
        .await;
    conflict.assert_status(409);

    let reserved = app
        .post("/w/rules-bridge/rules")
        .acting_as(&owner)
        .json(create_payload(&account_id, "learned-feedback:user-squat"))
        .await;
    reserved.assert_status(422);
    assert_eq!(reserved.json()["code"], "business_rule_reserved_idempotency_namespace");

    let list = app.get("/w/rules-bridge/rules").acting_as(&viewer).await;
    list.assert_status(200);
    let rules = list.json()["rules"].as_array().expect("rules").clone();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["id"], rule_id);
    assert_eq!(rules[0]["provenance_summary"]["name"], "Fuel outflows");
    assert_eq!(list.json()["versions"].as_array().expect("versions").len(), 1);
    assert!(!list.json()["accounts"].as_array().expect("accounts").is_empty());
    assert!(
        list.json()["simulation_summaries"]
            .as_array()
            .expect("simulation summaries")
            .is_empty()
    );

    let detail = app
        .get(format!("/w/rules-bridge/rules/{rule_id}"))
        .acting_as(&viewer)
        .await;
    detail.assert_status(200);
    assert_eq!(detail.json()["rule"]["status"], "draft");
    assert_eq!(
        detail.json()["versions"][0]["canonical_sha256"],
        created_body["canonical_sha256"]
    );
    assert!(!detail.json()["events"].as_array().expect("events").is_empty());

    create_workspace(&app, &owner, "Rules Other Co", "rules-other").await;
    let cross = app
        .get(format!("/w/rules-other/rules/{rule_id}"))
        .acting_as(&owner)
        .await;
    cross.assert_status(404);
}

#[laravel::test]
async fn rule_revision_and_lifecycle_transitions_are_exact_and_authorized(app: Application) {
    let owner = create_user("rules-lifecycle@example.com", "Lifecycle Owner").await;
    let viewer = create_user("rules-lifecycle-viewer@example.com", "Lifecycle Viewer").await;
    let ws_id = create_workspace(&app, &owner, "Lifecycle Co", "rules-lifecycle").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let account_id = expense_account_id(&app, &owner, "rules-lifecycle").await;
    let created = create_rule(&app, &owner, "rules-lifecycle", &account_id, "lifecycle-create").await;
    let rule_id = created["rule_id"].as_str().expect("rule id").to_string();
    let first_hash = created["canonical_sha256"].as_str().expect("first hash").to_string();

    let revision = app
        .post(format!("/w/rules-lifecycle/rules/{rule_id}/revisions"))
        .acting_as(&owner)
        .json(json!({
            "name": "Fuel tags",
            "priority": 20,
            "ast": tag_ast("fuel"),
            "idempotency_key": "lifecycle-edit",
        }))
        .await;
    revision.assert_status(201);
    assert_eq!(revision.json()["version_number"], 2);
    assert_ne!(revision.json()["canonical_sha256"], first_hash);

    let unknown_target = app
        .post(format!("/w/rules-lifecycle/rules/{rule_id}/transitions"))
        .acting_as(&owner)
        .json(json!({
            "target_status": "archived",
            "reason": null,
            "idempotency_key": "unknown-target",
        }))
        .await;
    unknown_target.assert_status(422);

    let invalid = app
        .post(format!("/w/rules-lifecycle/rules/{rule_id}/transitions"))
        .acting_as(&owner)
        .json(json!({
            "target_status": "enabled",
            "reason": null,
            "idempotency_key": "invalid-enable",
        }))
        .await;
    invalid.assert_status(409);

    let viewer_submit = app
        .post(format!("/w/rules-lifecycle/rules/{rule_id}/transitions"))
        .acting_as(&viewer)
        .json(json!({
            "target_status": "pending_approval",
            "reason": null,
            "idempotency_key": "viewer-submit",
        }))
        .await;
    viewer_submit.assert_status(403);

    let submit = transition_rule(&app, &owner, "rules-lifecycle", &rule_id, "pending_approval", "submit").await;
    assert_eq!(submit["status"], "pending_approval");
    let approve = transition_rule(&app, &owner, "rules-lifecycle", &rule_id, "approved", "approve").await;
    assert_eq!(approve["status"], "approved");
    let enable = transition_rule(&app, &owner, "rules-lifecycle", &rule_id, "enabled", "enable").await;
    assert_eq!(enable["status"], "enabled");
    let disable = transition_rule(&app, &owner, "rules-lifecycle", &rule_id, "disabled", "disable").await;
    assert_eq!(disable["status"], "disabled");

    let detail = app
        .get(format!("/w/rules-lifecycle/rules/{rule_id}"))
        .acting_as(&owner)
        .await;
    detail.assert_status(200);
    assert_eq!(detail.json()["versions"].as_array().expect("versions").len(), 2);
    assert_eq!(detail.json()["approvals"].as_array().expect("approvals").len(), 1);
    assert_eq!(detail.json()["rule"]["status"], "disabled");
}

#[laravel::test]
async fn rule_simulation_bridge_materializes_replays_and_isolates_workspaces(app: Application) {
    let owner = create_user("rules-simulation@example.com", "Simulation Owner").await;
    let viewer = create_user("rules-simulation-viewer@example.com", "Simulation Viewer").await;
    let ws_id = create_workspace(&app, &owner, "Rule Simulation Co", "rules-simulation").await;
    add_member(ws_id, viewer.id as i64, WorkspaceRole::Viewer).await;
    let account_id = expense_account_id(&app, &owner, "rules-simulation").await;
    let items = stage_items(&app, &owner, "rules-simulation", "simulation-upload").await;
    let item_id = items[0]["id"].as_str().expect("item id").to_string();
    let created = create_rule(&app, &owner, "rules-simulation", &account_id, "simulation-rule").await;
    let version_id = created["version_id"].as_str().expect("version id").to_string();

    let invalid = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&owner)
        .json(json!({
            "rule_version_ids": [],
            "ingestion_item_ids": [item_id],
            "expires_in_seconds": 3600,
            "idempotency_key": "invalid-simulation",
        }))
        .await;
    invalid.assert_status(422);

    let viewer_simulation = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&viewer)
        .json(json!({
            "rule_version_ids": [version_id],
            "ingestion_item_ids": [item_id],
            "expires_in_seconds": 3600,
            "idempotency_key": "viewer-simulation",
        }))
        .await;
    viewer_simulation.assert_status(403);

    let second = create_rule(&app, &owner, "rules-simulation", &account_id, "simulation-rule-two").await;
    let second_version_id = second["version_id"].as_str().expect("second version id").to_string();
    let cohort = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&owner)
        .json(json!({
            "rule_version_ids": [version_id, second_version_id],
            "ingestion_item_ids": [item_id],
            "expires_in_seconds": 3600,
            "idempotency_key": "simulation-inert-cohort",
        }))
        .await;
    cohort.assert_status(422);

    let payload = json!({
        "rule_version_ids": [version_id],
        "ingestion_item_ids": [item_id],
        "expires_in_seconds": 3600,
        "idempotency_key": "simulation-one",
    });
    let simulation = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&owner)
        .json(payload.clone())
        .await;
    simulation.assert_status(201);
    assert_eq!(simulation.json()["evaluation_count"], 1);
    assert_eq!(simulation.json()["inert_preview"], true);
    assert_eq!(simulation.json()["idempotent_replay"], false);
    let simulation_id = simulation.json()["simulation_id"]
        .as_str()
        .expect("simulation id")
        .to_string();

    let detail = app
        .get(format!("/w/rules-simulation/rules/simulations/{simulation_id}"))
        .acting_as(&viewer)
        .await;
    detail.assert_status(200);
    assert_eq!(detail.json()["freshness"], "fresh");
    assert_eq!(detail.json()["simulation"]["inert_preview"], true);
    assert_eq!(
        detail.json()["simulation"]["snapshot_sha256"],
        simulation.json()["snapshot_sha256"]
    );
    let evaluations = detail.json()["evaluations"].as_array().expect("evaluations").clone();
    assert_eq!(evaluations.len(), 1);
    assert_eq!(evaluations[0]["outcome"], "match");
    assert_eq!(
        evaluations[0]["output_json"]["effects"][0]["action_family"],
        "assign_category"
    );
    assert_eq!(evaluations[0]["description"], "HILLTOP FUEL");

    let replay = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&owner)
        .json(payload)
        .await;
    replay.assert_status(201);
    assert_eq!(replay.json()["idempotent_replay"], true);
    assert_eq!(replay.json()["simulation_id"], simulation_id);

    let conflict = app
        .post("/w/rules-simulation/rules/simulations")
        .acting_as(&owner)
        .json(json!({
            "rule_version_ids": [version_id],
            "ingestion_item_ids": [item_id],
            "expires_in_seconds": 3601,
            "idempotency_key": "simulation-one",
        }))
        .await;
    conflict.assert_status(409);

    create_workspace(&app, &owner, "Simulation Other Co", "rules-simulation-other").await;
    let cross = app
        .get(format!("/w/rules-simulation-other/rules/simulations/{simulation_id}"))
        .acting_as(&owner)
        .await;
    cross.assert_status(404);
}
