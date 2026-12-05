use laravel::auth::Auth;
use laravel::db;
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::Params;
use serde::Deserialize;

use crate::models::{User, Workspace, WorkspaceMember, WorkspaceRole};
use crate::tenancy::{CurrentWorkspace, with_admin_context};

#[derive(Deserialize)]
struct WorkspaceSlugParam {
    slug: String,
}

#[middleware]
pub async fn resolve_workspace(
    auth: Auth<User>,
    Params(WorkspaceSlugParam { slug }): Params<WorkspaceSlugParam>,
    mut request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };

    let user_id = user.id as i64;
    let resolved: Option<(Workspace, Option<WorkspaceMember>)> = with_admin_context(async move || {
        let workspace: Option<Workspace> = db::query!(
            "SELECT id, name, slug, functional_currency, timezone, fiscal_year_start_month,
                    coa_preset, tax_id, books_closed_through, created_by, created_at, updated_at
             FROM workspaces
             WHERE slug = {slug}"
        )
        .select_one_as()
        .await?;

        let Some(workspace) = workspace else {
            return Ok(None);
        };

        let workspace_id = workspace.id;
        let member: Option<WorkspaceMember> = db::query!(
            "SELECT id, workspace_id, user_id, role, created_at, updated_at
             FROM workspace_members
             WHERE workspace_id = {workspace_id} AND user_id = {user_id}"
        )
        .select_one_as()
        .await?;

        Ok(Some((workspace, member)))
    })
    .await?;

    let Some((workspace, member)) = resolved else {
        laravel::abort!(404, "Workspace not found");
    };

    let Some(member) = member else {
        laravel::abort!(403, "You do not have access to this workspace");
    };

    let role: WorkspaceRole = member.parsed_role()?;

    request.extensions_mut().insert(CurrentWorkspace {
        workspace,
        member,
        role,
    });

    Ok(next.run(request).await)
}
