use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::{Params, Query};
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props};
use crate::http::json::parse_json;
use crate::ingestion::bank_import_commit::{StagedBankImportCommitInput, StagedBankImportCommitService};
use crate::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use crate::ingestion::manual_csv::{ManualCsvStagingService, ManualCsvUploadInput};
use crate::ingestion::reconciliation_commit::{StagedReconciliationCommitInput, StagedReconciliationCommitService};
use crate::models::{
    IngestionEnvelope, IngestionEvent, IngestionItem, IngestionItemStagingAssignment, User, WorkspacePolicy,
};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct UpdateCompatibilityModePayload {
    pub mode: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
pub struct CommitStagedBankImportPayload {
    pub envelope_id: Uuid,
    pub item_ids: Vec<Uuid>,
    pub default_category_id: Uuid,
    #[serde(default)]
    pub post: bool,
}

#[derive(Deserialize)]
pub struct CommitStagedReconciliationPayload {
    pub envelope_id: Uuid,
    pub reconciliation_id: Uuid,
    pub item_ids: Vec<Uuid>,
}

#[derive(Deserialize)]
pub struct UploadManualCsvPayload {
    pub ingestion_idempotency_key: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub csv_content: Option<String>,
    #[serde(default)]
    pub csv_content_base64: Option<String>,
    #[serde(default)]
    pub financial_account_id: Option<Uuid>,
    #[serde(default)]
    pub date_format: Option<String>,
    #[serde(default = "default_positive_is_inflow")]
    pub positive_is_inflow: bool,
}

fn default_positive_is_inflow() -> bool {
    true
}

#[laravel::query]
pub struct IngestionListQuery {
    #[serde(default)]
    pub envelope_id: Option<Uuid>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct WorkspaceIngestionParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Debug, Serialize, db::FromRow)]
pub struct OpenProposalEffectProjection {
    pub proposal_item_id: Uuid,
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub proposal_status: String,
    pub action_family: String,
    pub effect: Value,
}

#[derive(Serialize, db::FromRow)]
struct ArtifactSummary {
    id: Uuid,
    artifact_kind: String,
    storage_backend: String,
    sha256: String,
    content_type: String,
    byte_size: i64,
    page_index: Option<i32>,
    renderer_name: Option<String>,
    renderer_version: Option<String>,
    normalized_transform: Option<Value>,
    retention_state: String,
    expires_at: Option<Timestamp>,
    purged_at: Option<Timestamp>,
    created_at: Timestamp,
}

#[derive(db::FromRow)]
struct ExtractionRowProvenance {
    status: String,
    source: String,
    model: Option<String>,
    prompt_version: Option<String>,
    error: Option<String>,
    created_at: Timestamp,
}

#[derive(db::FromRow)]
struct EvidenceArtifactBytes {
    data: Option<Vec<u8>>,
}

fn project_extraction_evidence(evidence: &Value) -> Value {
    const KEYS: &[&str] = &[
        "schema_version",
        "status",
        "confidence",
        "model",
        "extraction_row_model",
        "extraction_row_source",
        "source",
        "extraction_row_prompt_version",
        "prompt_version",
        "semantic_input_mode",
        "text_normalization",
        "evidence_normalization",
        "pages",
        "checks",
        "reasons",
        "line_count",
        "hard_validation_errors",
        "bounded_omissions",
        "line_provenance_truncated",
    ];
    let mut projected = serde_json::Map::new();
    if let Some(object) = evidence.as_object() {
        for key in KEYS {
            if let Some(value) = object.get(*key) {
                projected.insert((*key).to_string(), value.clone());
            }
        }
    }
    Value::Object(projected)
}

async fn extraction_provenance_payload(
    ws_id: Uuid,
    envelope: &IngestionEnvelope,
    artifacts: &[ArtifactSummary],
) -> laravel::Result<Value> {
    let Some(extraction_id) = envelope.source_extraction_id else {
        return Ok(Value::Null);
    };

    let extraction_row: Option<ExtractionRowProvenance> = db::query!(
        "SELECT status, source, model, prompt_version, error, created_at
         FROM statement_extractions
         WHERE workspace_id = {ws_id} AND id = {extraction_id}"
    )
    .select_one_as()
    .await?;

    let evidence_artifact = artifacts
        .iter()
        .find(|artifact| artifact.artifact_kind == "extraction_evidence");
    let (evidence_state, evidence) = match evidence_artifact {
        None => ("artifact_missing", Value::Null),
        Some(artifact) if artifact.retention_state == "purged" => ("artifact_purged", Value::Null),
        Some(artifact) => {
            let artifact_id = artifact.id;
            let row: Option<EvidenceArtifactBytes> = db::query!(
                "SELECT data FROM ingestion_artifacts
                 WHERE workspace_id = {ws_id} AND id = {artifact_id}"
            )
            .select_one_as()
            .await?;
            match row.and_then(|row| row.data) {
                None => ("artifact_bytes_missing", Value::Null),
                Some(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(value) => ("present", project_extraction_evidence(&value)),
                    Err(_) => ("artifact_unreadable", Value::Null),
                },
            }
        }
    };

    Ok(json!({
        "extraction_id": extraction_id,
        "evidence_state": evidence_state,
        "extraction_row": extraction_row.map(|row| json!({
            "status": row.status,
            "source": row.source,
            "model": row.model,
            "prompt_version": row.prompt_version,
            "error_recorded": row.error.is_some(),
            "created_at": row.created_at,
        })),
        "envelope": {
            "ingestion_state": envelope.ingestion_state,
            "quarantine_reason": envelope.quarantine_reason,
            "semantic_input_mode": envelope.semantic_input_mode,
            "prompt_version": envelope.prompt_version,
            "model_version": envelope.model_version,
            "parser_version": envelope.parser_version,
            "extraction_version": envelope.extraction_version,
            "normalization_version": envelope.normalization_version,
            "payload_sha256": envelope.payload_sha256,
            "normalized_payload_sha256": envelope.normalized_payload_sha256,
        },
        "evidence_artifact": evidence_artifact,
        "evidence": evidence,
    }))
}

pub async fn review_transactions_page(
    auth: Auth<User>,
    inertia: Inertia,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let (workspace, realtime) = shared_workspace_props(&current);

    Ok(inertia
        .render(
            "Review/Transactions",
            props! {
                workspace => workspace,
                realtime => realtime,
                can_upload => current.role.can_draft_journals(),
            },
        )
        .into_response())
}

pub async fn store_upload(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: UploadManualCsvPayload = parse_json(&request)?;

    let csv_bytes = match (payload.csv_content, payload.csv_content_base64) {
        (Some(_), Some(_)) => laravel::abort!(422, "Use either csv_content or csv_content_base64, not both"),
        (Some(content), None) => content.into_bytes(),
        (None, Some(encoded)) => match BASE64.decode(encoded.as_bytes()) {
            Ok(bytes) => bytes,
            Err(_) => laravel::abort!(422, "csv_content_base64 is not valid base64"),
        },
        (None, None) => laravel::abort!(422, "csv_content is required"),
    };
    if csv_bytes.is_empty() {
        laravel::abort!(422, "csv_content cannot be empty");
    }

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = ManualCsvUploadInput {
        workspace_id: ws_id,
        filename: payload.filename,
        csv_bytes,
        ingestion_idempotency_key: payload.ingestion_idempotency_key,
        financial_account_id: payload.financial_account_id,
        date_format: payload.date_format.unwrap_or_else(|| "YYYY-MM-DD".to_string()),
        positive_is_inflow: payload.positive_is_inflow,
    };

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let correlation_id = str::uuid();
        ManualCsvStagingService::stage_upload(input, crate::ingestion::IngestionActor::user(actor_id, correlation_id))
            .await
    })
    .await;

    match result {
        Ok(upload) => {
            let status = if upload.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "upload": upload }))).into_response())
        }
        Err(err) if err.status() == StatusCode::CONFLICT => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "code": "manual_csv_idempotency_conflict",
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

pub async fn store_bank_import_commit(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: CommitStagedBankImportPayload = parse_json(&request)?;
    if payload.post {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
    }

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = StagedBankImportCommitInput {
        workspace_id: ws_id,
        envelope_id: payload.envelope_id,
        item_ids: payload.item_ids,
        default_category_id: payload.default_category_id,
        post: payload.post,
    };

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        StagedBankImportCommitService::commit(
            input,
            role,
            crate::ingestion::IngestionActor::user(actor_id, str::uuid()),
        )
        .await
    })
    .await;

    match result {
        Ok(commit) => Ok((StatusCode::OK, Json(json!({ "commit": commit }))).into_response()),
        Err(err) if err.status() == StatusCode::CONFLICT => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "code": "staged_bank_import_commit_replay_conflict",
                "message": err.to_string(),
            })),
        )
            .into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

pub async fn store_reconciliation_commit(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;
    let payload: CommitStagedReconciliationPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = StagedReconciliationCommitInput {
        workspace_id: ws_id,
        envelope_id: payload.envelope_id,
        reconciliation_id: payload.reconciliation_id,
        item_ids: payload.item_ids,
    };

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        StagedReconciliationCommitService::commit(input, crate::ingestion::IngestionActor::user(actor_id, str::uuid()))
            .await
    })
    .await;

    match result {
        Ok(commit) => Ok((StatusCode::OK, Json(json!({ "commit": commit }))).into_response()),
        Err(err) if err.status() == StatusCode::CONFLICT => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "code": "staged_reconciliation_commit_replay_conflict",
                "message": err.to_string(),
            })),
        )
            .into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

pub async fn envelopes_index(
    auth: Auth<User>,
    Query(query): Query<IngestionListQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let envelopes = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let envelopes: Vec<IngestionEnvelope> = db::query!(
            "SELECT * FROM ingestion_envelopes
             WHERE workspace_id = {ws_id}
             ORDER BY created_at DESC, id DESC
             LIMIT {limit}"
        )
        .select_as()
        .await?;
        Ok(envelopes)
    })
    .await?;

    Ok(Json(json!({ "envelopes": envelopes })))
}

pub async fn envelopes_show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceIngestionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let envelope_id = params.id;
    let result = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let envelope: Option<IngestionEnvelope> = db::query!(
            "SELECT * FROM ingestion_envelopes
             WHERE workspace_id = {ws_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            return Ok(None);
        };
        let artifacts: Vec<ArtifactSummary> = db::query!(
            "SELECT id, artifact_kind, storage_backend, sha256, content_type, byte_size, page_index,
                    renderer_name, renderer_version, normalized_transform, retention_state, expires_at, purged_at, created_at
             FROM ingestion_artifacts
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY created_at ASC, id ASC"
        )
        .select_as()
        .await?;
        let events: Vec<IngestionEvent> = db::query!(
            "SELECT * FROM ingestion_events
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 200"
        )
        .select_as()
        .await?;
        let item_count: i64 = db::query!(
            "SELECT COUNT(*) FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        let extraction_provenance = extraction_provenance_payload(ws_id, &envelope, &artifacts).await?;
        Ok(Some((envelope, artifacts, events, item_count, extraction_provenance)))
    })
    .await?;

    let Some((envelope, artifacts, events, item_count, extraction_provenance)) = result else {
        laravel::abort!(404, "Ingestion envelope not found");
    };
    Ok(Json(json!({
        "envelope": envelope,
        "artifacts": artifacts,
        "events": events,
        "item_count": item_count,
        "extraction_provenance": extraction_provenance,
    })))
}

pub async fn items_index(
    auth: Auth<User>,
    Query(query): Query<IngestionListQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let items = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let items: Vec<IngestionItem> = if let Some(envelope_id) = query.envelope_id {
            db::query!(
                "SELECT * FROM ingestion_items
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
                 ORDER BY row_index ASC, id ASC
                 LIMIT {limit}"
            )
            .select_as()
            .await?
        } else {
            db::query!(
                "SELECT * FROM ingestion_items
                 WHERE workspace_id = {ws_id}
                 ORDER BY created_at DESC, id DESC
                 LIMIT {limit}"
            )
            .select_as()
            .await?
        };
        Ok(items)
    })
    .await?;

    Ok(Json(json!({ "items": items })))
}

pub async fn items_show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceIngestionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let item_id = params.id;
    let result = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let item: Option<IngestionItem> = db::query!(
            "SELECT * FROM ingestion_items
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .select_one_as()
        .await?;
        let Some(item) = item else {
            return Ok(None);
        };
        let envelope_id = item.envelope_id;
        let envelope: Option<IngestionEnvelope> = db::query!(
            "SELECT * FROM ingestion_envelopes
             WHERE workspace_id = {ws_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let artifacts: Vec<ArtifactSummary> = db::query!(
            "SELECT id, artifact_kind, storage_backend, sha256, content_type, byte_size, page_index,
                    renderer_name, renderer_version, normalized_transform, retention_state, expires_at, purged_at, created_at
             FROM ingestion_artifacts
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY created_at ASC, id ASC"
        )
        .select_as()
        .await?;
        let events: Vec<IngestionEvent> = db::query!(
            "SELECT * FROM ingestion_events
             WHERE workspace_id = {ws_id} AND item_id = {item_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 200"
        )
        .select_as()
        .await?;
        let staging_assignment: Option<IngestionItemStagingAssignment> = db::query!(
            "SELECT * FROM ingestion_item_staging_assignments
             WHERE workspace_id = {ws_id} AND item_id = {item_id}"
        )
        .select_one_as()
        .await?;
        let open_proposal_effects: Vec<OpenProposalEffectProjection> = db::query!(
            "SELECT pi.id AS proposal_item_id, pi.proposal_id, pi.payload_version_id,
                    p.status AS proposal_status, pi.action_family, pi.effect
             FROM proposal_items pi
             JOIN proposals p
               ON p.workspace_id = pi.workspace_id AND p.id = pi.proposal_id
             WHERE pi.workspace_id = {ws_id}
               AND pi.ingestion_item_id = {item_id}
               AND pi.payload_version_id = p.active_payload_version_id
               AND pi.outcome_status IS NULL
               AND p.status IN ('draft', 'pending_review', 'approved', 'applying')
             ORDER BY pi.proposal_id ASC, pi.action_family ASC
             LIMIT 50"
        )
        .select_as()
        .await?;
        let extraction_provenance = match envelope.as_ref() {
            Some(envelope) => extraction_provenance_payload(ws_id, envelope, &artifacts).await?,
            None => Value::Null,
        };
        Ok(Some((
            item,
            envelope,
            artifacts,
            events,
            staging_assignment,
            open_proposal_effects,
            extraction_provenance,
        )))
    })
    .await?;

    let Some((item, envelope, artifacts, events, staging_assignment, open_proposal_effects, extraction_provenance)) =
        result
    else {
        laravel::abort!(404, "Ingestion item not found");
    };
    Ok(Json(json!({
        "item": item,
        "envelope": envelope,
        "artifacts": artifacts,
        "events": events,
        "staging_assignment": staging_assignment,
        "open_proposal_effects": open_proposal_effects,
        "extraction_provenance": extraction_provenance,
    })))
}

pub async fn artifact_bytes(
    auth: Auth<User>,
    Params(params): Params<WorkspaceIngestionParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let artifact_id = params.id;
    let artifact = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        #[derive(db::FromRow)]
        struct ArtifactBytesRow {
            artifact_kind: String,
            content_type: String,
            sha256: String,
            retention_state: String,
            data: Option<Vec<u8>>,
        }

        let artifact: Option<ArtifactBytesRow> = db::query!(
            "SELECT artifact_kind, content_type, sha256, retention_state, data
             FROM ingestion_artifacts
             WHERE workspace_id = {ws_id} AND id = {artifact_id}"
        )
        .select_one_as()
        .await?;
        Ok(artifact)
    })
    .await?;

    let Some(artifact) = artifact else {
        laravel::abort!(404, "Ingestion artifact not found");
    };
    if artifact.artifact_kind != "rendered_page" || artifact.content_type != "image/png" {
        laravel::abort!(404, "Ingestion artifact bytes are not available for this artifact kind");
    }
    if artifact.retention_state == "purged" {
        laravel::abort!(410, "Ingestion artifact evidence has been purged");
    }
    let Some(data) = artifact.data else {
        laravel::abort!(404, "Ingestion artifact bytes are unavailable");
    };
    if hex::encode(Sha256::digest(&data)) != artifact.sha256 {
        laravel::abort!(422, "Ingestion artifact bytes do not match their immutable hash");
    }

    Ok(Response::new(data)
        .with_status(StatusCode::OK)
        .with_header("content-type", artifact.content_type.as_str())
        .with_header("cache-control", "private, no-store")
        .with_header("x-content-type-options", "nosniff"))
}

async fn compatibility_state_json(
    workspace_id: Uuid,
    user_id: i64,
    role: crate::models::WorkspaceRole,
) -> laravel::Result<Value> {
    with_workspace_context(workspace_id, Some(user_id), role, async move |_ctx| {
        let mode = CompatibilityService::current_mode(workspace_id).await?;
        let capabilities = CompatibilityService::capabilities(mode);
        let statement_line_external_id =
            CompatibilityService::statement_line_external_id_preflight(workspace_id).await?;
        let extraction_bridge_backfill =
            CompatibilityService::extraction_bridge_backfill_preflight(workspace_id).await?;
        Ok(json!({
            "mode": mode.as_str(),
            "capabilities": capabilities,
            "preflight": {
                "statement_line_external_id": statement_line_external_id,
                "extraction_bridge_backfill": extraction_bridge_backfill,
            }
        }))
    })
    .await
}

pub async fn compatibility_show(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let state = compatibility_state_json(current.workspace.id, user.id as i64, current.role).await?;
    Ok(Json(state))
}

pub async fn compatibility_update_mode(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
        .await?;
    let payload: UpdateCompatibilityModePayload = parse_json(&request)?;
    let Ok(next) = CompatibilityMode::parse(&payload.mode) else {
        laravel::abort!(422, "Unknown ingestion compatibility mode");
    };

    let ws_id = current.workspace.id;
    let user_id = user.id as i64;
    let role = current.role;
    let actor = crate::ingestion::IngestionActor::user(user_id, str::uuid());
    let updated = with_workspace_context(ws_id, Some(user_id), role, async move |_ctx| {
        CompatibilityService::set_mode(ws_id, role, next, actor, payload.reason).await
    })
    .await;
    if let Err(err) = updated {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "code": "ingestion_compatibility_mode_rejected",
                "message": err.to_string(),
            })),
        )
            .into_response());
    }

    let state = compatibility_state_json(ws_id, user_id, role).await?;
    Ok(Json(state).into_response())
}
