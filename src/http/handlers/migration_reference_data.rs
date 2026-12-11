use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::json;

use crate::http::handlers::workspaces::current_workspace;
use crate::migration::reference_data::ReferenceDataApplicationService;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceMigrationBatchParam {
    #[allow(dead_code)]
    slug: String,
    batch_id: Uuid,
}

pub async fn store(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_migration, &current.workspace)
        .await?;
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        ReferenceDataApplicationService::apply(workspace_id, params.batch_id, actor_user_id).await
    })
    .await;

    match result {
        Ok(application) => {
            let status = if application.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "application": application }))).into_response())
        }
        Err(err) if err.status() == StatusCode::CONFLICT => {
            Ok((StatusCode::CONFLICT, Json(json!({ "message": err.to_string() }))).into_response())
        }
        Err(err) if err.status() == StatusCode::UNPROCESSABLE_ENTITY => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
        Err(err) if err.status() == StatusCode::NOT_FOUND => {
            Ok((StatusCode::NOT_FOUND, Json(json!({ "message": err.to_string() }))).into_response())
        }
        Err(err) => Err(err),
    }
}
