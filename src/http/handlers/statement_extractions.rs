use laravel::auth::{Auth, Authorizable};
use laravel::db::{self, Json as DbJson};
use laravel::http::{Json, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::reconciliations::map_domain_err;
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{User, WorkspacePolicy};
use crate::statement_reading::extraction::StatementExtraction;
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceExtractionParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(db::FromRow)]
struct ExtractionRow {
    status: String,
    result: Option<DbJson<StatementExtraction>>,
    reconciliation_id: Option<Uuid>,
}

pub async fn show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceExtractionParam>,
    request: laravel::http::Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let extraction_id = params.id;
    let row = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let row: Option<ExtractionRow> = db::query!(
            "SELECT status, result, reconciliation_id
             FROM statement_extractions
             WHERE workspace_id = {ws_id} AND id = {extraction_id}"
        )
        .select_one_as()
        .await?;
        Ok(row)
    })
    .await;

    let Some(row) = map_domain_err(row)? else {
        laravel::abort!(404, "Statement extraction not found");
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "extraction_id": extraction_id,
            "status": row.status,
            "reconciliation_id": row.reconciliation_id,
            "extraction": row.result.map(|DbJson(extraction)| extraction),
        })),
    ))
}
