use app::models::{User, WorkspaceRole};
use app::tenancy::with_admin_context;
use laravel::db;
use laravel::foundation::Application;
use laravel::hash::Password;
use laravel::model::create;
use laravel::str::{self, Uuid};
use laravel::testing::MakesHttpRequests;
use serde_json::{Value, json};

async fn make_user(name: &str, email: &str) -> laravel::Result<User> {
    let pw = Password::from("CoaTestPass!2026");
    create!(User {
        name,
        email,
        password: &pw,
    })
    .await
}

async fn add_member(ws_id: Uuid, user: &User, role: WorkspaceRole) -> laravel::Result<()> {
    let member_id = str::uuid();
    let uid = user.id as i64;
    let role_str = role.as_str().to_string();
    with_admin_context(async move || {
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {uid}, {role_str})"
        )
        .insert()
        .await?;
        Ok(())
    })
    .await
}

async fn create_workspace(app: &Application, owner: &User, name: &str, slug: &str, ccy: &str) -> Uuid {
    let resp = app
        .post("/workspaces")
        .acting_as(owner)
        .json(json!({
            "name": name,
            "slug": slug,
            "functional_currency": ccy,
            "timezone": "Asia/Manila"
        }))
        .await;
    resp.assert_status(201);
    resp.json()["workspace"]["id"].as_str().unwrap().parse().unwrap()
}

#[laravel::test]
async fn accounts_presets_and_import_enforce_manage_coa_rbac(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner COA", "owner-coa-rbac@example.com").await?;
    let admin = make_user("Admin COA", "admin-coa-rbac@example.com").await?;
    let accountant = make_user("Accountant COA", "acct-coa-rbac@example.com").await?;
    let bookkeeper = make_user("Bookkeeper COA", "bk-coa-rbac@example.com").await?;
    let viewer = make_user("Viewer COA", "viewer-coa-rbac@example.com").await?;

    let ws_id = create_workspace(&app, &owner, "RBAC COA Co", "rbac-coa-co", "PHP").await;
    add_member(ws_id, &admin, WorkspaceRole::Admin).await?;
    add_member(ws_id, &accountant, WorkspaceRole::Accountant).await?;
    add_member(ws_id, &bookkeeper, WorkspaceRole::Bookkeeper).await?;
    add_member(ws_id, &viewer, WorkspaceRole::Viewer).await?;

    for denied in [&bookkeeper, &viewer] {
        app.get("/w/rbac-coa-co/accounts/presets")
            .acting_as(denied)
            .await
            .assert_status(403);

        app.post("/w/rbac-coa-co/accounts/presets/preview")
            .acting_as(denied)
            .json(json!({ "preset_id": "philippines_smb" }))
            .await
            .assert_status(403);

        app.post("/w/rbac-coa-co/accounts/presets/apply")
            .acting_as(denied)
            .json(json!({ "preset_id": "philippines_smb" }))
            .await
            .assert_status(403);

        app.post("/w/rbac-coa-co/accounts/import")
            .acting_as(denied)
            .json(json!({
                "rows": [{
                    "name": "Denied Expense",
                    "account_number": "69100",
                    "account_type": "expense"
                }]
            }))
            .await
            .assert_status(403);
    }

    for allowed in [&owner, &admin, &accountant] {
        let cat = app.get("/w/rbac-coa-co/accounts/presets").acting_as(allowed).await;
        cat.assert_status(200);
        let body: Value = cat.json();
        assert_eq!(body["recommended_preset_id"], "philippines_smb");
        assert_eq!(body["presets"].as_array().unwrap().len(), 2);
    }

    Ok(())
}

#[laravel::test]
async fn accounts_presets_preview_conflict_renumber_plan_hash_and_apply(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner Preset", "owner-preset@example.com").await?;
    let ws_id = create_workspace(&app, &owner, "Preset Co", "preset-co", "USD").await;

    // Clear auto-seeded accounts & mappings so we can test fresh preview + conflict handling.
    with_admin_context(async move || {
        db::query!("DELETE FROM category_mappings WHERE workspace_id = {ws_id}")
            .delete()
            .await?;
        db::query!("DELETE FROM tax_codes WHERE workspace_id = {ws_id}")
            .delete()
            .await?;
        db::query!("DELETE FROM accounts WHERE workspace_id = {ws_id}")
            .delete()
            .await?;
        db::query!("UPDATE workspaces SET coa_preset = NULL WHERE id = {ws_id}")
            .update()
            .await?;
        Ok(())
    })
    .await?;

    // Create a conflicting account using preset number "10100" (preset expects asset) with type expense,
    // plus a same-type account "10200" with missing subtype to verify reuse + will_fill_subtype.
    app.post("/w/preset-co/accounts")
        .acting_as(&owner)
        .json(json!({
            "account_number": "10100",
            "name": "Legacy Expense Bucket",
            "account_type": "expense"
        }))
        .await
        .assert_status(201);

    app.post("/w/preset-co/accounts")
        .acting_as(&owner)
        .json(json!({
            "account_number": "10200",
            "name": "Primary Checking",
            "account_type": "asset"
        }))
        .await
        .assert_status(201);

    // Unknown preset returns 422
    app.post("/w/preset-co/accounts/presets/preview")
        .acting_as(&owner)
        .json(json!({ "preset_id": "nonexistent_preset" }))
        .await
        .assert_status(422);

    // Preview philippines_smb with renumber on conflict
    let preview_resp = app
        .post("/w/preset-co/accounts/presets/preview")
        .acting_as(&owner)
        .json(json!({
            "preset_id": "philippines_smb",
            "options": { "on_conflict": "renumber" }
        }))
        .await;
    preview_resp.assert_status(200);
    let preview: Value = preview_resp.json();
    assert_eq!(preview["preset_id"], "philippines_smb");
    assert_eq!(preview["is_noop"], false);
    assert_eq!(preview["conflicts"].as_array().unwrap().len(), 1);
    assert_eq!(preview["conflicts"][0]["account_number"], "10100");
    assert_eq!(preview["conflicts"][0]["existing_account_type"], "expense");
    assert_eq!(preview["conflicts"][0]["preset_account_type"], "asset");
    assert_eq!(preview["will_reuse"].as_array().unwrap().len(), 1);
    assert_eq!(preview["will_fill_subtype"].as_array().unwrap().len(), 1);
    assert!(
        preview["will_create"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["renumbered_from"] == "10100" && c["account_number"] != "10100")
    );
    let plan_hash = preview["plan_hash"].as_str().unwrap().to_string();
    assert!(!plan_hash.is_empty());

    // Mismatched expected_plan_hash returns 409 Conflict
    app.post("/w/preset-co/accounts/presets/apply")
        .acting_as(&owner)
        .json(json!({
            "preset_id": "philippines_smb",
            "expected_plan_hash": "deadbeef",
            "options": { "on_conflict": "renumber" }
        }))
        .await
        .assert_status(409);

    // Apply with valid plan_hash (JSON response)
    let apply_resp = app
        .post("/w/preset-co/accounts/presets/apply")
        .acting_as(&owner)
        .json(json!({
            "preset_id": "philippines_smb",
            "expected_plan_hash": plan_hash,
            "options": { "on_conflict": "renumber" }
        }))
        .await;
    apply_resp.assert_status(200);
    let applied: Value = apply_resp.json();
    assert_eq!(
        applied["created"].as_u64().unwrap(),
        preview["will_create"].as_array().unwrap().len() as u64
    );
    assert_eq!(
        applied["mappings_written"].as_u64().unwrap(),
        preview["will_map"].as_array().unwrap().len() as u64
    );

    // Re-previewing the same preset is now a no-op (existing conflict account 10100 remains untouched,
    // and the renumbered Cash on Hand matches by name+type!).
    let noop_preview = app
        .post("/w/preset-co/accounts/presets/preview")
        .acting_as(&owner)
        .json(json!({
            "preset_id": "philippines_smb",
            "options": { "on_conflict": "renumber" }
        }))
        .await;
    noop_preview.assert_status(200);
    let noop_body: Value = noop_preview.json();
    assert_eq!(noop_body["is_noop"], true);
    assert_eq!(noop_body["will_create"].as_array().unwrap().len(), 0);
    assert_eq!(noop_body["will_map"].as_array().unwrap().len(), 0);
    assert_eq!(noop_body["will_fill_subtype"].as_array().unwrap().len(), 0);

    // Applying philippines_smb also seeds PH BIR tax codes on non-PHP workspaces
    let tax_code_count: i64 = with_admin_context(async move || {
        let cnt: i64 = db::query!("SELECT COUNT(*) FROM tax_codes WHERE workspace_id = {ws_id}")
            .scalar()
            .await?
            .unwrap_or(0);
        Ok(cnt)
    })
    .await?;
    assert!(tax_code_count > 0);

    // X-Inertia apply returns 303 See Other -> /w/{slug}/accounts
    let inertia_apply = app
        .post("/w/preset-co/accounts/presets/apply")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .json(json!({
            "preset_id": "general_small_business",
            "options": { "on_conflict": "skip" }
        }))
        .await;
    inertia_apply.assert_status(303);
    assert_eq!(inertia_apply.header("location"), Some("/w/preset-co/accounts"));

    Ok(())
}

#[laravel::test]
async fn accounts_import_is_atomic_and_matches_single_account_validation(app: Application) -> laravel::Result<()> {
    let owner = make_user("Owner Import", "owner-import@example.com").await?;
    let ws_id = create_workspace(&app, &owner, "Import Co", "import-co", "PHP").await;

    let count_accounts = async || -> laravel::Result<i64> {
        with_admin_context(async move || {
            let cnt: i64 = db::query!("SELECT COUNT(*) FROM accounts WHERE workspace_id = {ws_id}")
                .scalar()
                .await?
                .unwrap_or(0);
            Ok(cnt)
        })
        .await
    };

    let initial_count = count_accounts().await?;

    // Empty rows -> 422
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({ "rows": [] }))
        .await
        .assert_status(422);

    // Invalid account_type on row 2 -> entire batch rolls back (0 rows added)
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Should Roll Back 1",
                    "account_number": "68100",
                    "account_type": "expense"
                },
                {
                    "name": "Bad Type Row",
                    "account_number": "68200",
                    "account_type": "imaginary_type"
                }
            ]
        }))
        .await
        .assert_status(422);
    assert_eq!(count_accounts().await?, initial_count);

    // Missing account_number -> 422, 0 rows added
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Should Roll Back 2",
                    "account_number": "68101",
                    "account_type": "expense"
                },
                {
                    "name": "No Number Row",
                    "account_type": "expense"
                }
            ]
        }))
        .await
        .assert_status(422);
    assert_eq!(count_accounts().await?, initial_count);

    // Duplicate account_number within batch -> 422, 0 rows added
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Dup One",
                    "account_number": "68300",
                    "account_type": "expense"
                },
                {
                    "name": "Dup Two",
                    "account_number": "68300",
                    "account_type": "expense"
                }
            ]
        }))
        .await
        .assert_status(422);
    assert_eq!(count_accounts().await?, initial_count);

    // Mismatched parent account_type (existing 10100 is asset, child is expense) -> 422, 0 rows added
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Valid Sibling",
                    "account_number": "68400",
                    "account_type": "expense"
                },
                {
                    "name": "Mismatched Parent Child",
                    "account_number": "68401",
                    "parent_account_number": "10100",
                    "account_type": "expense"
                }
            ]
        }))
        .await
        .assert_status(422);
    assert_eq!(count_accounts().await?, initial_count);

    // Valid atomic import with in-batch parent/child (child listed before parent!) + deactivated status
    let ok_resp = app
        .post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Cloud Hosting Child",
                    "account_number": "68501",
                    "parent_account_number": "68500",
                    "account_type": "expense",
                    "status": "active",
                    "description": "Monthly cloud bills"
                },
                {
                    "name": "Infrastructure Parent",
                    "account_number": "68500",
                    "account_type": "expense",
                    "status": "active"
                },
                {
                    "name": "Legacy Archived Expense",
                    "account_number": "68502",
                    "account_type": "expense",
                    "status": "deactivated"
                }
            ]
        }))
        .await;
    ok_resp.assert_status(201);
    let ok_body: Value = ok_resp.json();
    assert_eq!(ok_body["imported"], 3);
    assert_eq!(ok_body["skipped"], 0);
    assert_eq!(ok_body["failed"], 0);
    assert_eq!(count_accounts().await?, initial_count + 3);

    let accounts = ok_body["accounts"].as_array().unwrap();
    let parent = accounts.iter().find(|a| a["account_number"] == "68500").unwrap();
    let child = accounts.iter().find(|a| a["account_number"] == "68501").unwrap();
    let archived = accounts.iter().find(|a| a["account_number"] == "68502").unwrap();
    assert_eq!(child["parent_id"], parent["id"]);
    assert_eq!(archived["is_active"], false);

    // X-Inertia import returns 303 See Other -> /w/{slug}/accounts
    let inertia_import = app
        .post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .header("X-Inertia", "true")
        .header("X-Requested-With", "XMLHttpRequest")
        .json(json!({
            "rows": [
                {
                    "name": "Inertia Imported Expense",
                    "account_number": "68600",
                    "account_type": "expense"
                }
            ]
        }))
        .await;
    inertia_import.assert_status(303);
    assert_eq!(inertia_import.header("location"), Some("/w/import-co/accounts"));
    assert_eq!(count_accounts().await?, initial_count + 4);

    // Ambiguous parent_name (two accounts with same name + type) -> 422, 0 rows added
    app.post("/w/import-co/accounts/import")
        .acting_as(&owner)
        .json(json!({
            "rows": [
                {
                    "name": "Duplicate Parent Name",
                    "account_number": "68701",
                    "account_type": "expense"
                },
                {
                    "name": "Duplicate Parent Name",
                    "account_number": "68702",
                    "account_type": "expense"
                },
                {
                    "name": "Ambiguous Child",
                    "account_number": "68703",
                    "parent_name": "Duplicate Parent Name",
                    "account_type": "expense"
                }
            ]
        }))
        .await
        .assert_status(422);
    assert_eq!(count_accounts().await?, initial_count + 4);

    Ok(())
}
