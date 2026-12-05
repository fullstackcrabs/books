use laravel::testing::prelude::*;

use app::models::{User, Workspace, WorkspaceMember, WorkspacePolicy, WorkspaceRole};
use laravel::auth::Authorizable;
use laravel::db;
use laravel::hash;
use laravel::str::{self, Uuid};

async fn create_user(name: &str, email: &str) -> laravel::Result<User> {
    let pw = hash::make("password123").await?;
    db::query!(
        "INSERT INTO users (name, email, email_verified_at, password, created_at, updated_at)
         VALUES ({name}, {email}, now(), {pw}, now(), now())
         RETURNING id, name, email, email_verified_at, password, remember_token, created_at, updated_at"
    )
    .insert_returning_as::<User>()
    .await?
    .ok_or_else(|| laravel::Error::msg("failed to insert user"))
}

async fn create_workspace_with_owner(slug: &str, owner: &User) -> laravel::Result<(Workspace, Uuid)> {
    let ws_id = str::uuid();
    let owner_id = owner.id as i64;
    let ws: Workspace = db::query!(
        "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
         VALUES ({ws_id}, 'RBAC Test Co', {slug}, 'PHP', 'Asia/Manila', {owner_id})
         RETURNING id, name, slug, functional_currency, timezone, fiscal_year_start_month,
                   coa_preset, tax_id, books_closed_through, created_by, created_at, updated_at"
    )
    .insert_returning_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("failed to insert workspace"))?;

    let member_id = str::uuid();
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({member_id}, {ws_id}, {owner_id}, 'owner')"
    )
    .insert()
    .await?;

    Ok((ws, member_id))
}

#[laravel::test]
async fn five_role_rbac_policy_matrix_enforces_all_permissions(_app: Application) -> laravel::Result<()> {
    let owner = create_user("Owner", "owner@rbac.test").await?;
    let admin = create_user("Admin", "admin@rbac.test").await?;
    let accountant = create_user("Accountant", "accountant@rbac.test").await?;
    let bookkeeper = create_user("Bookkeeper", "bookkeeper@rbac.test").await?;
    let viewer = create_user("Viewer", "viewer@rbac.test").await?;
    let outsider = create_user("Outsider", "outsider@rbac.test").await?;

    let (ws, _) = create_workspace_with_owner("rbac-matrix", &owner).await?;
    let ws_id = ws.id;

    for (u, role) in [
        (&admin, WorkspaceRole::Admin),
        (&accountant, WorkspaceRole::Accountant),
        (&bookkeeper, WorkspaceRole::Bookkeeper),
        (&viewer, WorkspaceRole::Viewer),
    ] {
        let mid = str::uuid();
        let uid = u.id as i64;
        let role_str = role.as_str();
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({mid}, {ws_id}, {uid}, {role_str})"
        )
        .insert()
        .await?;
    }

    // Outsider cannot even view
    assert!(!outsider.can(WorkspacePolicy::view, &ws).await?);

    // Owner has full permissions
    assert!(owner.can(WorkspacePolicy::delete_workspace, &ws).await?);
    assert!(owner.can(WorkspacePolicy::manage_owners, &ws).await?);
    assert!(owner.can(WorkspacePolicy::manage_members, &ws).await?);
    assert!(owner.can(WorkspacePolicy::close_periods, &ws).await?);
    assert!(owner.can(WorkspacePolicy::draft_journals, &ws).await?);
    assert!(owner.can(WorkspacePolicy::post_journals, &ws).await?);

    // Admin can manage members/settings/webhooks/COA/periods and draft/post journals,
    // but NOT delete workspace or manage owners
    assert!(!admin.can(WorkspacePolicy::delete_workspace, &ws).await?);
    assert!(!admin.can(WorkspacePolicy::manage_owners, &ws).await?);
    assert!(admin.can(WorkspacePolicy::manage_members, &ws).await?);
    assert!(admin.can(WorkspacePolicy::manage_webhooks, &ws).await?);
    assert!(admin.can(WorkspacePolicy::close_periods, &ws).await?);
    assert!(admin.can(WorkspacePolicy::draft_journals, &ws).await?);
    assert!(admin.can(WorkspacePolicy::post_journals, &ws).await?);

    // Accountant can manage COA, close periods, void/reverse, draft, post, reconcile,
    // but NOT manage members/settings
    assert!(!accountant.can(WorkspacePolicy::manage_members, &ws).await?);
    assert!(!accountant.can(WorkspacePolicy::manage_settings, &ws).await?);
    assert!(accountant.can(WorkspacePolicy::manage_coa, &ws).await?);
    assert!(accountant.can(WorkspacePolicy::close_periods, &ws).await?);
    assert!(accountant.can(WorkspacePolicy::void_or_reverse_journals, &ws).await?);
    assert!(accountant.can(WorkspacePolicy::draft_journals, &ws).await?);
    assert!(accountant.can(WorkspacePolicy::post_journals, &ws).await?);

    // Bookkeeper can draft journals & reconcile, but NOT post journals, manage COA, close periods, or void/reverse
    assert!(!bookkeeper.can(WorkspacePolicy::manage_coa, &ws).await?);
    assert!(!bookkeeper.can(WorkspacePolicy::close_periods, &ws).await?);
    assert!(!bookkeeper.can(WorkspacePolicy::void_or_reverse_journals, &ws).await?);
    assert!(!bookkeeper.can(WorkspacePolicy::post_journals, &ws).await?);
    assert!(bookkeeper.can(WorkspacePolicy::draft_journals, &ws).await?);
    assert!(bookkeeper.can(WorkspacePolicy::reconcile, &ws).await?);

    // Viewer can only view
    assert!(viewer.can(WorkspacePolicy::view, &ws).await?);
    assert!(!viewer.can(WorkspacePolicy::draft_journals, &ws).await?);
    assert!(!viewer.can(WorkspacePolicy::post_journals, &ws).await?);
    assert!(!viewer.can(WorkspacePolicy::reconcile, &ws).await?);

    Ok(())
}

#[laravel::test]
async fn last_owner_protection_blocks_demotion_and_removal_at_app_and_db_layers(
    _app: Application,
) -> laravel::Result<()> {
    let owner1 = create_user("Sole Owner", "sole-owner@rbac.test").await?;
    let owner2 = create_user("Second Owner", "second-owner@rbac.test").await?;
    let (ws, owner1_member_id) = create_workspace_with_owner("last-owner-guard", &owner1).await?;

    // Application guard rejects sole owner demotion/removal
    assert!(
        WorkspaceMember::ensure_not_last_owner(ws.id, owner1_member_id)
            .await
            .is_err()
    );

    // Postgres trigger rejects direct SQL demotion of sole owner
    let demote_err = db::query!("UPDATE workspace_members SET role = 'admin' WHERE id = {owner1_member_id}")
        .update()
        .await;
    assert!(demote_err.is_err(), "DB trigger must block demoting the last owner");

    // Postgres trigger rejects direct SQL deletion of sole owner
    let delete_err = db::query!("DELETE FROM workspace_members WHERE id = {owner1_member_id}")
        .delete()
        .await;
    assert!(delete_err.is_err(), "DB trigger must block deleting the last owner");

    // Adding a second owner allows demoting the first owner
    let owner2_member_id = str::uuid();
    let ws_id = ws.id;
    let owner2_id = owner2.id as i64;
    db::query!(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role)
         VALUES ({owner2_member_id}, {ws_id}, {owner2_id}, 'owner')"
    )
    .insert()
    .await?;

    WorkspaceMember::ensure_not_last_owner(ws.id, owner1_member_id).await?;
    db::query!("UPDATE workspace_members SET role = 'admin' WHERE id = {owner1_member_id}")
        .update()
        .await?;

    Ok(())
}
