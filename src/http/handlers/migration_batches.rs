use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::inertia::{Inertia, props};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props};
use crate::migration::mapping_review::load_reference_target_snapshot_for_read;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

const INVENTORY_PREVIEW_LIMIT: i64 = 200;

#[derive(Deserialize)]
pub struct WorkspaceMigrationBatchParam {
    #[allow(dead_code)]
    slug: String,
    batch_id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceMigrationTargetParam {
    #[allow(dead_code)]
    slug: String,
    target_type: String,
    target_id: Uuid,
}

pub async fn page(auth: Auth<User>, inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let (workspace, realtime) = shared_workspace_props(&current);
    Ok(inertia
        .render(
            "Migration/Index",
            props! {
                workspace => workspace,
                realtime => realtime,
                can_manage_migration => current.role.can_manage_migration(),
            },
        )
        .into_response())
}

pub async fn target_snapshot(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationTargetParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let workspace_id = current.workspace.id;
    let role = current.role;
    let actor_user_id = Some(user.id as i64);
    let target_type = params.target_type;
    let target_id = params.target_id;

    let snapshot = with_workspace_context(workspace_id, actor_user_id, role, async move |_ctx| {
        load_reference_target_snapshot_for_read(workspace_id, &target_type, target_id).await
    })
    .await?;
    let Some((snapshot, active)) = snapshot else {
        laravel::abort!(404, "migration reuse target not found");
    };

    Ok(Json(json!({
        "target_id": target_id,
        "active": active,
        "snapshot": snapshot,
    }))
    .into_response())
}

pub async fn index(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let workspace_id = current.workspace.id;
    let role = current.role;
    let actor_user_id = Some(user.id as i64);

    let batches = with_workspace_context(workspace_id, actor_user_id, role, async move |_ctx| {
        let rows: Vec<BatchListRow> = laravel::db::query!(
            "SELECT id, root_batch_id, batch_kind, status, migration_mode,
                    cutoff_date::text AS cutoff_date, functional_currency, timezone,
                    source_snapshot_sha256, created_at::text AS created_at, updated_at::text AS updated_at
             FROM migration_batches
             WHERE workspace_id = {workspace_id}
             ORDER BY created_at DESC, id DESC
             LIMIT 20"
        )
        .select_as()
        .await?;

        let mut batches = Vec::with_capacity(rows.len());
        for row in rows {
            let object_count: i64 = laravel::db::query!(
                "SELECT COUNT(*) FROM migration_objects
                 WHERE workspace_id = {workspace_id} AND batch_id = {row.id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            batches.push(json!({
                "id": row.id,
                "root_batch_id": row.root_batch_id,
                "batch_kind": row.batch_kind,
                "status": row.status,
                "migration_mode": row.migration_mode,
                "cutoff_date": row.cutoff_date,
                "functional_currency": row.functional_currency,
                "timezone": row.timezone,
                "source_snapshot_sha256": row.source_snapshot_sha256,
                "object_count": object_count,
                "created_at": row.created_at,
                "updated_at": row.updated_at,
            }));
        }
        Ok(batches)
    })
    .await?;

    Ok(Json(json!({ "batches": batches })).into_response())
}

pub async fn show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let workspace_id = current.workspace.id;
    let batch_id = params.batch_id;
    let role = current.role;
    let actor_user_id = Some(user.id as i64);

    let detail = with_workspace_context(workspace_id, actor_user_id, role, async move |_ctx| {
        load_batch_detail(workspace_id, batch_id).await
    })
    .await?;

    Ok(Json(detail).into_response())
}

async fn load_batch_detail(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Value> {
    let batch: Option<BatchDetailRow> = laravel::db::query!(
        "SELECT id, root_batch_id, batch_kind, status, migration_mode,
                cutoff_date::text AS cutoff_date, functional_currency, timezone,
                source_system, import_lane, source_product_region,
                source_snapshot_sha256, batch_config_sha256, idempotency_key,
                created_at::text AS created_at, updated_at::text AS updated_at
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}"
    )
    .select_one_as()
    .await?;
    let Some(batch) = batch else {
        laravel::abort!(404, "migration batch not found");
    };

    let artifact: Option<ArtifactRow> = laravel::db::query!(
        "SELECT id, artifact_kind, filename, content_type, byte_size,
                payload_sha256, parser_version, metadata, created_at::text AS created_at
         FROM migration_source_artifacts
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
         ORDER BY created_at ASC, id ASC
         LIMIT 1"
    )
    .select_one_as()
    .await?;

    let operation: Option<OperationRow> = laravel::db::query!(
        "SELECT id, operation_key, operation_type, status, attempt_count,
                failure_reason, request_sha256, result_sha256,
                created_at::text AS created_at, updated_at::text AS updated_at
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
         ORDER BY ordering_index ASC, id ASC
         LIMIT 1"
    )
    .select_one_as()
    .await?;

    let authority: Option<AuthorityRow> = laravel::db::query!(
        "SELECT current_authoritative_system, migration_interaction_mode, parallel_run_write_policy,
                comparison_epoch
         FROM workspace_migration_states
         WHERE workspace_id = {workspace_id}"
    )
    .select_one_as()
    .await?;

    let totals: Option<InventoryTotalsRow> = laravel::db::query!(
        "SELECT COUNT(*)::bigint AS object_count,
                COUNT(*) FILTER (WHERE states.disposition = 'quarantined')::bigint AS quarantined_count,
                COUNT(*) FILTER (WHERE states.disposition = 'skipped_non_goal')::bigint AS skipped_non_goal_count
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}"
    )
    .select_one_as()
    .await?;

    let by_type: Vec<InventoryTypeRow> = laravel::db::query!(
        "SELECT objects.source_object_type,
                COUNT(*)::bigint AS object_count,
                COUNT(*) FILTER (WHERE states.disposition = 'quarantined')::bigint AS quarantined_count,
                COUNT(*) FILTER (WHERE states.disposition = 'skipped_non_goal')::bigint AS skipped_non_goal_count,
                COUNT(*) FILTER (WHERE objects.presence_state = 'present')::bigint AS present_count,
                COUNT(*) FILTER (WHERE objects.presence_state <> 'present')::bigint AS not_present_count
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}
         GROUP BY objects.source_object_type
         ORDER BY objects.source_object_type ASC"
    )
    .select_as()
    .await?;

    let object_rows: Vec<InventoryObjectRow> = laravel::db::query!(
        "SELECT objects.id, objects.object_identity_id, objects.source_object_type,
                objects.source_object_id, objects.presence_state, objects.payload_sha256,
                objects.canonical_payload_json, states.disposition, states.exception_reason_code
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id} AND objects.batch_id = {batch_id}
         ORDER BY objects.source_object_type ASC, objects.id ASC
         LIMIT {INVENTORY_PREVIEW_LIMIT}"
    )
    .select_as()
    .await?;

    let objects = object_rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id,
                "object_identity_id": row.object_identity_id,
                "source_object_type": row.source_object_type,
                "source_object_id": row.source_object_id,
                "presence_state": row.presence_state,
                "disposition": row.disposition,
                "exception_reason_code": row.exception_reason_code,
                "payload_sha256": row.payload_sha256,
                "summary": inventory_object_summary(&row.canonical_payload_json),
            })
        })
        .collect::<Vec<_>>();

    let totals = totals.unwrap_or(InventoryTotalsRow {
        object_count: 0,
        quarantined_count: 0,
        skipped_non_goal_count: 0,
    });

    Ok(json!({
        "batch": {
            "id": batch.id,
            "root_batch_id": batch.root_batch_id,
            "batch_kind": batch.batch_kind,
            "status": batch.status,
            "migration_mode": batch.migration_mode,
            "cutoff_date": batch.cutoff_date,
            "functional_currency": batch.functional_currency,
            "timezone": batch.timezone,
            "source_system": batch.source_system,
            "import_lane": batch.import_lane,
            "source_product_region": batch.source_product_region,
            "source_snapshot_sha256": batch.source_snapshot_sha256,
            "batch_config_sha256": batch.batch_config_sha256,
            "idempotency_key": batch.idempotency_key,
            "created_at": batch.created_at,
            "updated_at": batch.updated_at,
        },
        "artifact": artifact.map(|artifact| json!({
            "id": artifact.id,
            "artifact_kind": artifact.artifact_kind,
            "filename": artifact.filename,
            "content_type": artifact.content_type,
            "byte_size": artifact.byte_size,
            "payload_sha256": artifact.payload_sha256,
            "parser_version": artifact.parser_version,
            "metadata": artifact.metadata,
            "created_at": artifact.created_at,
        })),
        "operation": operation.map(|operation| json!({
            "id": operation.id,
            "operation_key": operation.operation_key,
            "operation_type": operation.operation_type,
            "status": operation.status,
            "attempt_count": operation.attempt_count,
            "failure_reason": operation.failure_reason,
            "request_sha256": operation.request_sha256,
            "result_sha256": operation.result_sha256,
            "created_at": operation.created_at,
            "updated_at": operation.updated_at,
        })),
        "workspace_authority": authority.map(|authority| json!({
            "current_authoritative_system": authority.current_authoritative_system,
            "migration_interaction_mode": authority.migration_interaction_mode,
            "parallel_run_write_policy": authority.parallel_run_write_policy,
            "comparison_epoch": authority.comparison_epoch,
        })),
        "inventory": {
            "object_count": totals.object_count,
            "quarantined_count": totals.quarantined_count,
            "skipped_non_goal_count": totals.skipped_non_goal_count,
            "by_type": by_type,
            "objects": objects,
            "preview_limit": INVENTORY_PREVIEW_LIMIT,
        }
    }))
}

fn inventory_object_summary(payload: &Value) -> Value {
    let mut fields = serde_json::Map::new();
    for container in ["normalized", "fields"] {
        if let Some(object) = payload.get(container).and_then(Value::as_object) {
            for (key, value) in object.iter().take(16) {
                if value.is_string() || value.is_boolean() || value.is_null() {
                    fields.insert(key.clone(), value.clone());
                }
            }
            if !fields.is_empty() {
                break;
            }
        }
    }
    json!({
        "source": payload.get("source").cloned().unwrap_or(Value::Null),
        "fields": Value::Object(fields),
    })
}

#[derive(laravel::db::FromRow)]
struct BatchListRow {
    id: Uuid,
    root_batch_id: Uuid,
    batch_kind: String,
    status: String,
    migration_mode: String,
    cutoff_date: String,
    functional_currency: String,
    timezone: String,
    source_snapshot_sha256: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(laravel::db::FromRow)]
struct BatchDetailRow {
    id: Uuid,
    root_batch_id: Uuid,
    batch_kind: String,
    status: String,
    migration_mode: String,
    cutoff_date: String,
    functional_currency: String,
    timezone: String,
    source_system: String,
    import_lane: String,
    source_product_region: Option<String>,
    source_snapshot_sha256: Option<String>,
    batch_config_sha256: String,
    idempotency_key: String,
    created_at: String,
    updated_at: String,
}

#[derive(laravel::db::FromRow)]
struct ArtifactRow {
    id: Uuid,
    artifact_kind: String,
    filename: Option<String>,
    content_type: Option<String>,
    byte_size: Option<i64>,
    payload_sha256: String,
    parser_version: String,
    metadata: Value,
    created_at: String,
}

#[derive(laravel::db::FromRow)]
struct OperationRow {
    id: Uuid,
    operation_key: String,
    operation_type: String,
    status: String,
    attempt_count: i32,
    failure_reason: Option<String>,
    request_sha256: String,
    result_sha256: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(laravel::db::FromRow)]
struct AuthorityRow {
    current_authoritative_system: String,
    migration_interaction_mode: String,
    parallel_run_write_policy: Option<String>,
    comparison_epoch: i64,
}

#[derive(laravel::db::FromRow)]
struct InventoryTotalsRow {
    object_count: i64,
    quarantined_count: i64,
    skipped_non_goal_count: i64,
}

#[derive(laravel::db::FromRow, serde::Serialize)]
struct InventoryTypeRow {
    source_object_type: String,
    object_count: i64,
    quarantined_count: i64,
    skipped_non_goal_count: i64,
    present_count: i64,
    not_present_count: i64,
}

#[derive(laravel::db::FromRow)]
struct InventoryObjectRow {
    id: Uuid,
    object_identity_id: Uuid,
    source_object_type: String,
    source_object_id: Option<String>,
    presence_state: String,
    payload_sha256: String,
    canonical_payload_json: Value,
    disposition: String,
    exception_reason_code: Option<String>,
}
