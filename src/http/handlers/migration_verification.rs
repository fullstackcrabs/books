use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::migration::verification::{
    MigrationVerificationService, VerificationAcceptanceInput, VerificationRunResult,
};
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceMigrationBatchParam {
    #[allow(dead_code)]
    slug: String,
    batch_id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceMigrationReportParam {
    #[allow(dead_code)]
    slug: String,
    report_id: Uuid,
}

#[derive(Deserialize)]
pub struct AcceptVerificationDifferencePayload {
    pub reason: String,
    pub corrective_fallback_expectation: Option<String>,
    pub acceptance_scope: Option<Value>,
}

async fn run_verification(
    auth: Auth<User>,
    params: WorkspaceMigrationBatchParam,
    request: Request,
    kind: &'static str,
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
    let batch_id = params.batch_id;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| match kind {
        "pre" => MigrationVerificationService::validate_pre_commit(workspace_id, batch_id, actor_user_id).await,
        "post" => MigrationVerificationService::verify_post_commit(workspace_id, batch_id, actor_user_id).await,
        _ => MigrationVerificationService::verify_final_cutover(workspace_id, batch_id, actor_user_id).await,
    })
    .await;
    verification_result_response(result)
}

fn verification_result_response(result: laravel::Result<VerificationRunResult>) -> laravel::Result<Response> {
    match result {
        Ok(verification) => {
            let status = if verification.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "verification": verification }))).into_response())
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

pub async fn store_pre_commit(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    run_verification(auth, params, request, "pre").await
}

pub async fn store_post_commit(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    run_verification(auth, params, request, "post").await
}

pub async fn store_final_cutover(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    run_verification(auth, params, request, "final").await
}

pub async fn store_acceptance(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationReportParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_migration, &current.workspace)
        .await?;
    let payload: AcceptVerificationDifferencePayload = parse_json(&request)?;
    let input = VerificationAcceptanceInput {
        workspace_id: current.workspace.id,
        verification_report_id: params.report_id,
        actor_user_id: user.id as i64,
        reason: payload.reason,
        corrective_fallback_expectation: payload.corrective_fallback_expectation,
        acceptance_scope: payload.acceptance_scope,
    };
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationVerificationService::accept_documented_difference(input).await
    })
    .await;
    match result {
        Ok(acceptance) => {
            let status = if acceptance.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "acceptance": acceptance }))).into_response())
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

#[derive(db::FromRow)]
struct VerificationReportListRow {
    id: Uuid,
    batch_id: Uuid,
    operation_id: Option<Uuid>,
    verification_type: String,
    overall_result: String,
    critical_count: i32,
    blocking_count: i32,
    report_sha256: String,
}

pub async fn index(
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
    let batch_id = params.batch_id;
    let reports = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        let rows: Vec<VerificationReportListRow> = db::query!(
            "SELECT id, batch_id, operation_id, verification_type, overall_result,
                    critical_count, blocking_count, report_sha256
             FROM migration_verification_reports
             WHERE workspace_id = {workspace_id} AND batch_id = {batch_id}
             ORDER BY created_at ASC, id ASC"
        )
        .select_as()
        .await?;
        Ok::<Vec<Value>, laravel::Error>(
            rows.into_iter()
                .map(|row| {
                    json!({
                        "id": row.id,
                        "batch_id": row.batch_id,
                        "operation_id": row.operation_id,
                        "verification_type": row.verification_type,
                        "overall_result": row.overall_result,
                        "critical_count": row.critical_count,
                        "blocking_count": row.blocking_count,
                        "report_sha256": row.report_sha256,
                    })
                })
                .collect(),
        )
    })
    .await?;
    Ok(Json(json!({ "reports": reports })).into_response())
}

#[derive(db::FromRow)]
struct VerificationReportDetailRow {
    id: Uuid,
    batch_id: Uuid,
    operation_id: Option<Uuid>,
    verification_type: String,
    verifier_version: String,
    rules_version: String,
    overall_result: String,
    critical_count: i32,
    blocking_count: i32,
    summary_json: Value,
    report_sha256: String,
}

#[derive(db::FromRow)]
struct ControlTotalRow {
    id: Uuid,
    report_kind: String,
    subject_type: String,
    subject_key: String,
    measure: String,
    period_start: Option<laravel::time::civil::Date>,
    period_end: Option<laravel::time::civil::Date>,
    currency_code: Option<String>,
    accounting_basis: Option<String>,
    expected_value: Option<laravel::numeric::Decimal>,
    actual_value: Option<laravel::numeric::Decimal>,
    delta_value: Option<laravel::numeric::Decimal>,
    expected_count: Option<i64>,
    actual_count: Option<i64>,
    count_delta: Option<i64>,
    canonical_comparison_sha256: String,
    tolerance_policy_json: Value,
    result: String,
}

#[derive(db::FromRow)]
struct VerificationExceptionRow {
    id: Uuid,
    control_total_id: Option<Uuid>,
    object_identity_id: Option<Uuid>,
    migration_object_id: Option<Uuid>,
    severity: String,
    reason_code: String,
    status: String,
    owner_explanation: String,
}

#[derive(db::FromRow)]
struct AcceptanceRow {
    id: Uuid,
    acceptance_scope_json: Value,
    reason: String,
    corrective_fallback_expectation: Option<String>,
    signer_user_id: i64,
    signer_capability: String,
}

pub async fn show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationReportParam>,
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
    let report_id = params.report_id;
    let body = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        let report: VerificationReportDetailRow = db::query!(
            "SELECT id, batch_id, operation_id, verification_type, verifier_version, rules_version,
                    overall_result, critical_count, blocking_count, summary_json, report_sha256
             FROM migration_verification_reports
             WHERE workspace_id = {workspace_id} AND id = {report_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration verification report not found"))?;
        let input_snapshot_id: Option<Uuid> = db::query!(
            "SELECT input_snapshot_id FROM migration_verification_report_inputs
             WHERE workspace_id = {workspace_id} AND verification_report_id = {report_id}
             ORDER BY position ASC LIMIT 1"
        )
        .scalar()
        .await?
        .flatten();
        let controls: Vec<ControlTotalRow> = db::query!(
            "SELECT id, report_kind, subject_type, subject_key, measure,
                    period_start, period_end, currency_code, accounting_basis,
                    expected_value, actual_value, delta_value, expected_count, actual_count, count_delta,
                    canonical_comparison_sha256, tolerance_policy_json, result
             FROM migration_control_totals
             WHERE workspace_id = {workspace_id} AND verification_report_id = {report_id}
             ORDER BY report_kind ASC, subject_type ASC, subject_key ASC, measure ASC, id ASC"
        )
        .select_as()
        .await?;
        let exceptions: Vec<VerificationExceptionRow> = db::query!(
            "SELECT id, control_total_id, object_identity_id, migration_object_id,
                    severity, reason_code, status, owner_explanation
             FROM migration_exceptions
             WHERE workspace_id = {workspace_id} AND verification_report_id = {report_id}
             ORDER BY severity ASC, reason_code ASC, id ASC"
        )
        .select_as()
        .await?;
        let acceptances: Vec<AcceptanceRow> = db::query!(
            "SELECT id, acceptance_scope_json, reason, corrective_fallback_expectation,
                    signer_user_id, signer_capability
             FROM migration_verification_acceptances
             WHERE workspace_id = {workspace_id} AND verification_report_id = {report_id}
             ORDER BY created_at ASC, id ASC"
        )
        .select_as()
        .await?;
        Ok::<Value, laravel::Error>(json!({
            "report": {
                "id": report.id,
                "batch_id": report.batch_id,
                "operation_id": report.operation_id,
                "input_snapshot_id": input_snapshot_id,
                "verification_type": report.verification_type,
                "verifier_version": report.verifier_version,
                "rules_version": report.rules_version,
                "overall_result": report.overall_result,
                "critical_count": report.critical_count,
                "blocking_count": report.blocking_count,
                "summary": report.summary_json,
                "report_sha256": report.report_sha256,
            },
            "control_totals": controls.into_iter().map(|row| json!({
                "id": row.id,
                "report_kind": row.report_kind,
                "subject_type": row.subject_type,
                "subject_key": row.subject_key,
                "measure": row.measure,
                "period_start": row.period_start,
                "period_end": row.period_end,
                "currency_code": row.currency_code,
                "accounting_basis": row.accounting_basis,
                "expected_value": row.expected_value,
                "actual_value": row.actual_value,
                "delta_value": row.delta_value,
                "expected_count": row.expected_count,
                "actual_count": row.actual_count,
                "count_delta": row.count_delta,
                "canonical_comparison_sha256": row.canonical_comparison_sha256,
                "tolerance_policy": row.tolerance_policy_json,
                "result": row.result,
            })).collect::<Vec<_>>(),
            "exceptions": exceptions.into_iter().map(|row| json!({
                "id": row.id,
                "control_total_id": row.control_total_id,
                "object_identity_id": row.object_identity_id,
                "migration_object_id": row.migration_object_id,
                "severity": row.severity,
                "reason_code": row.reason_code,
                "status": row.status,
                "owner_explanation": row.owner_explanation,
            })).collect::<Vec<_>>(),
            "acceptances": acceptances.into_iter().map(|row| json!({
                "id": row.id,
                "acceptance_scope": row.acceptance_scope_json,
                "reason": row.reason,
                "corrective_fallback_expectation": row.corrective_fallback_expectation,
                "signer_user_id": row.signer_user_id,
                "signer_capability": row.signer_capability,
            })).collect::<Vec<_>>(),
        }))
    })
    .await;
    match body {
        Ok(body) => Ok(Json(body).into_response()),
        Err(err) if err.status() == StatusCode::NOT_FOUND => {
            Ok((StatusCode::NOT_FOUND, Json(json!({ "message": err.to_string() }))).into_response())
        }
        Err(err) => Err(err),
    }
}
