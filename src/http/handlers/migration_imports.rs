use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use crate::accounting::parse_import_date;
use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::migration::snapshot_import::{MigrationSnapshotImportInput, MigrationSnapshotImportService};
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct StoreMigrationImportPayload {
    pub filename: String,
    #[serde(default)]
    pub content_type: Option<String>,
    pub content_base64: String,
    pub idempotency_key: String,
    #[serde(default = "default_migration_mode")]
    pub migration_mode: String,
    pub cutoff_date: String,
    #[serde(default)]
    pub source_product_region: Option<String>,
}

fn default_migration_mode() -> String {
    "full_history".to_string()
}

pub async fn store(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_migration, &current.workspace)
        .await?;
    let payload: StoreMigrationImportPayload = parse_json(&request)?;
    let bytes = match BASE64.decode(payload.content_base64.as_bytes()) {
        Ok(bytes) => bytes,
        Err(_) => laravel::abort!(422, "content_base64 is not valid base64"),
    };
    let cutoff_date = match parse_import_date(&payload.cutoff_date, "YYYY-MM-DD") {
        Ok(date) => date,
        Err(message) => laravel::abort!(422, message),
    };

    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let input = MigrationSnapshotImportInput {
        workspace_id,
        actor_user_id,
        filename: payload.filename,
        content_type: payload.content_type,
        bytes,
        idempotency_key: payload.idempotency_key,
        migration_mode: payload.migration_mode,
        cutoff_date,
        source_product_region: payload.source_product_region,
    };
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationSnapshotImportService::import(input).await
    })
    .await;

    match result {
        Ok(import) => {
            let status = if import.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "import": import }))).into_response())
        }
        Err(err) if err.status() == StatusCode::CONFLICT => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "code": "migration_import_idempotency_conflict",
                "message": err.to_string(),
            })),
        )
            .into_response()),
        Err(err) if err.status() == StatusCode::UNPROCESSABLE_ENTITY => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
        Err(err) => Err(err),
    }
}
