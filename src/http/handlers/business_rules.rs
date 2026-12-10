use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::numeric::Decimal;
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::business_rules::{
    BusinessRuleService, BusinessRuleStatus, EditBusinessRuleInput, NewBusinessRuleInput, NewRuleSimulationInput,
    SimulationFreshness, TransitionBusinessRuleInput,
};
use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props, wants_inertia_or_html};
use crate::http::json::parse_json;
use crate::ingestion::IngestionActor;
use crate::models::{
    Account, BusinessRule, BusinessRuleEvent, BusinessRuleVersion, BusinessRuleVersionApproval, FinancialAccount,
    Party, RuleSimulation, User, WorkspacePolicy,
};
use crate::rules::RuleOrigin;
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceRuleParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceRuleSimulationParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct CreateBusinessRulePayload {
    pub name: String,
    pub priority: i64,
    pub ast: Value,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct EditBusinessRulePayload {
    pub name: String,
    pub priority: i64,
    pub ast: Value,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct TransitionBusinessRulePayload {
    pub target_status: String,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct CreateRuleSimulationPayload {
    pub rule_version_ids: Vec<Uuid>,
    pub ingestion_item_ids: Vec<Uuid>,
    pub expires_in_seconds: i64,
    pub idempotency_key: String,
}

#[derive(Serialize, db::FromRow)]
struct RuleSimulationSummaryRow {
    rule_id: Uuid,
    simulation_id: Uuid,
    snapshot_sha256: String,
    inert_preview: bool,
    expires_at: Timestamp,
    created_at: Timestamp,
    evaluation_count: i64,
    match_count: i64,
    no_match_count: i64,
    conflict_count: i64,
}

#[derive(Serialize, db::FromRow)]
struct RuleEvaluationDetailRow {
    id: Uuid,
    rule_version_id: Uuid,
    ingestion_item_id: Uuid,
    outcome: String,
    output_json: Value,
    version_number: i32,
    canonical_sha256: String,
    row_index: i32,
    transaction_date: Date,
    description: String,
    amount: Decimal,
    currency_code: String,
    direction: String,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
}

#[derive(Serialize, db::FromRow)]
struct RuleFeedbackProvenanceRow {
    rule_version_id: Uuid,
    rule_version_number: i32,
    rule_canonical_sha256: String,
    feedback_event_id: Uuid,
    position: i32,
    ingestion_item_id: Uuid,
    envelope_id: Uuid,
    row_index: i32,
    external_line_id: Option<String>,
    extraction_id: Option<Uuid>,
    page: Option<i32>,
    bbox: Option<Value>,
    feedback_kind: String,
    polarity: String,
    action_family: String,
    pattern_description_normalized: String,
    direction: String,
    currency_code: String,
    target_kind: String,
    financial_account_id: Option<Uuid>,
    prior_value: Value,
    new_value: Value,
    prior_source_type: String,
    prior_source: Value,
    reason: Option<String>,
    actor_type: String,
    actor_user_id: i64,
    correlation_id: Uuid,
    feedback_sequence: i64,
    created_at: Timestamp,
}

pub async fn index(auth: Auth<User>, inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    if wants_inertia_or_html(&request) {
        let (workspace, realtime) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Rules/Index",
                props! {
                    workspace => workspace,
                    realtime => realtime,
                    can_draft => current.role.can_draft_journals(),
                    can_post => current.role.can_post_journals(),
                },
            )
            .into_response());
    }

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let (rules, versions, simulation_summaries, accounts, parties, financial_accounts) =
        with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
            load_rule_index_data(ws_id, 100).await
        })
        .await?;

    Ok(Json(json!({
        "rules": rules,
        "versions": versions,
        "simulation_summaries": simulation_summaries,
        "accounts": accounts,
        "parties": parties,
        "financial_accounts": financial_accounts,
    }))
    .into_response())
}

pub async fn show(
    auth: Auth<User>,
    Params(WorkspaceRuleParam { id, .. }): Params<WorkspaceRuleParam>,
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
    let detail = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        load_rule_detail_data(ws_id, id).await
    })
    .await;

    let Some((rule, versions, events, approvals, simulations, feedback_provenance)) = detail? else {
        laravel::abort!(404, "Business rule not found");
    };

    Ok(Json(json!({
        "rule": rule,
        "versions": versions,
        "events": events,
        "approvals": approvals,
        "simulations": simulations,
        "feedback_provenance": feedback_provenance,
    }))
    .into_response())
}

pub async fn store(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: CreateBusinessRulePayload = parse_json(&request)?;
    validate_editor_payload(&payload.name, payload.priority, &payload.idempotency_key)?;

    let input = NewBusinessRuleInput {
        workspace_id: current.workspace.id,
        owner_user_id: Some(user.id as i64),
        origin: RuleOrigin::Workspace,
        priority: payload.priority,
        initial_status: BusinessRuleStatus::Draft,
        ast: payload.ast,
        provenance_summary: editor_provenance(&payload.name, "created"),
        agent_provenance: None,
        idempotency_key: payload.idempotency_key,
    };
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let outcome = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        BusinessRuleService::create(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;

    match outcome {
        Ok(outcome) => Ok((StatusCode::CREATED, Json(rule_outcome_json(&outcome))).into_response()),
        Err(err) => business_rule_error_response(err),
    }
}

pub async fn store_revision(
    auth: Auth<User>,
    Params(WorkspaceRuleParam { id, .. }): Params<WorkspaceRuleParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: EditBusinessRulePayload = parse_json(&request)?;
    validate_editor_payload(&payload.name, payload.priority, &payload.idempotency_key)?;

    let input = EditBusinessRuleInput {
        workspace_id: current.workspace.id,
        rule_id: id,
        priority: payload.priority,
        ast: payload.ast,
        provenance_summary: editor_provenance(&payload.name, "revised"),
        idempotency_key: payload.idempotency_key,
    };
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let outcome = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        BusinessRuleService::edit(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;

    match outcome {
        Ok(outcome) => Ok((StatusCode::CREATED, Json(rule_outcome_json(&outcome))).into_response()),
        Err(err) => business_rule_error_response(err),
    }
}

pub async fn store_transition(
    auth: Auth<User>,
    Params(WorkspaceRuleParam { id, .. }): Params<WorkspaceRuleParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let payload: TransitionBusinessRulePayload = parse_json(&request)?;
    validate_idempotency_key(&payload.idempotency_key)?;
    let Ok(target_status) = BusinessRuleStatus::parse(payload.target_status.trim()) else {
        laravel::abort!(
            422,
            "target_status must be learned, suggested, draft, pending_approval, approved, enabled, disabled, rejected, or superseded"
        );
    };
    if let Some(reason) = payload.reason.as_deref()
        && reason.len() > 1024
    {
        laravel::abort!(422, "reason must be at most 1024 bytes");
    }

    let input = TransitionBusinessRuleInput {
        workspace_id: current.workspace.id,
        rule_id: id,
        target_status,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let outcome = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        BusinessRuleService::transition(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;

    match outcome {
        Ok(outcome) => Ok(Json(rule_outcome_json(&outcome)).into_response()),
        Err(err) => business_rule_error_response(err),
    }
}

pub async fn store_simulation(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: CreateRuleSimulationPayload = parse_json(&request)?;
    validate_idempotency_key(&payload.idempotency_key)?;

    let input = NewRuleSimulationInput {
        workspace_id: current.workspace.id,
        rule_version_ids: payload.rule_version_ids,
        ingestion_item_ids: payload.ingestion_item_ids,
        expires_in_seconds: payload.expires_in_seconds,
        idempotency_key: payload.idempotency_key,
    };
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let outcome = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        BusinessRuleService::simulate(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;

    match outcome {
        Ok(outcome) => Ok((StatusCode::CREATED, Json(simulation_outcome_json(&outcome))).into_response()),
        Err(err) => business_rule_error_response(err),
    }
}

pub async fn show_simulation(
    auth: Auth<User>,
    Params(WorkspaceRuleSimulationParam { id, .. }): Params<WorkspaceRuleSimulationParam>,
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
    let detail = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let simulation: Option<RuleSimulation> =
            db::query!("SELECT * FROM rule_simulations WHERE workspace_id = {ws_id} AND id = {id}")
                .select_one_as()
                .await?;
        let Some(simulation) = simulation else {
            return Ok(None);
        };
        let freshness = BusinessRuleService::simulation_freshness(ws_id, id).await?;
        let evaluations: Vec<RuleEvaluationDetailRow> = db::query!(
            "SELECT re.id, re.rule_version_id, re.ingestion_item_id, re.outcome, re.output_json,
                    rv.version_number, rv.canonical_sha256,
                    ii.row_index, ii.transaction_date, ii.description, ii.amount, ii.currency_code, ii.direction,
                    ii.ingestion_state, ii.review_state, ii.commit_state
             FROM rule_evaluations re
             JOIN business_rule_versions rv
               ON rv.workspace_id = re.workspace_id
              AND rv.id = re.rule_version_id
             JOIN ingestion_items ii
               ON ii.workspace_id = re.workspace_id
              AND ii.id = re.ingestion_item_id
             WHERE re.workspace_id = {ws_id} AND re.simulation_id = {id}
             ORDER BY ii.row_index ASC, rv.version_number ASC, re.rule_version_id ASC"
        )
        .select_as()
        .await?;
        Ok(Some((simulation, freshness, evaluations)))
    })
    .await;

    let Some((simulation, freshness, evaluations)) = detail? else {
        laravel::abort!(404, "Rule simulation not found");
    };

    Ok(Json(json!({
        "simulation": simulation,
        "freshness": simulation_freshness_str(freshness),
        "evaluations": evaluations,
    }))
    .into_response())
}

async fn load_rule_index_data(
    ws_id: Uuid,
    limit: i64,
) -> laravel::Result<(
    Vec<BusinessRule>,
    Vec<BusinessRuleVersion>,
    Vec<RuleSimulationSummaryRow>,
    Vec<Account>,
    Vec<Party>,
    Vec<FinancialAccount>,
)> {
    let rules: Vec<BusinessRule> = db::query!(
        "SELECT * FROM business_rules
         WHERE workspace_id = {ws_id}
         ORDER BY updated_at DESC, id DESC
         LIMIT {limit}"
    )
    .select_as()
    .await?;
    let versions: Vec<BusinessRuleVersion> = db::query!(
        "WITH visible_rules AS (
             SELECT id FROM business_rules
             WHERE workspace_id = {ws_id}
             ORDER BY updated_at DESC, id DESC
             LIMIT {limit}
         )
         SELECT rv.* FROM business_rule_versions rv
         JOIN visible_rules vr ON vr.id = rv.rule_id
         WHERE rv.workspace_id = {ws_id}
         ORDER BY rv.rule_id ASC, rv.version_number DESC"
    )
    .select_as()
    .await?;
    let simulation_summaries: Vec<RuleSimulationSummaryRow> = db::query!(
        "WITH visible_rules AS (
             SELECT id FROM business_rules
             WHERE workspace_id = {ws_id}
             ORDER BY updated_at DESC, id DESC
             LIMIT {limit}
         ), latest_simulations AS (
             SELECT DISTINCT ON (rv.rule_id)
                    rv.rule_id, rs.id AS simulation_id, rs.snapshot_sha256, rs.inert_preview, rs.expires_at, rs.created_at
             FROM business_rule_versions rv
             JOIN visible_rules vr ON vr.id = rv.rule_id
             JOIN rule_evaluations re
               ON re.workspace_id = rv.workspace_id
              AND re.rule_version_id = rv.id
             JOIN rule_simulations rs
               ON rs.workspace_id = re.workspace_id
              AND rs.id = re.simulation_id
             WHERE rv.workspace_id = {ws_id}
             ORDER BY rv.rule_id, rs.created_at DESC, rs.id DESC
         )
         SELECT ls.rule_id, ls.simulation_id, ls.snapshot_sha256, ls.inert_preview, ls.expires_at, ls.created_at,
                COUNT(re.id) AS evaluation_count,
                COUNT(re.id) FILTER (WHERE re.outcome = 'match') AS match_count,
                COUNT(re.id) FILTER (WHERE re.outcome = 'no_match') AS no_match_count,
                COUNT(re.id) FILTER (WHERE re.outcome = 'conflict') AS conflict_count
         FROM latest_simulations ls
         JOIN rule_evaluations re
           ON re.workspace_id = {ws_id}
          AND re.simulation_id = ls.simulation_id
         JOIN business_rule_versions rv
           ON rv.workspace_id = re.workspace_id
          AND rv.id = re.rule_version_id
          AND rv.rule_id = ls.rule_id
         GROUP BY ls.rule_id, ls.simulation_id, ls.snapshot_sha256, ls.inert_preview, ls.expires_at, ls.created_at"
    )
    .select_as()
    .await?;
    let accounts: Vec<Account> = db::query!(
        "SELECT * FROM accounts
         WHERE workspace_id = {ws_id}
         ORDER BY account_number ASC, id ASC
         LIMIT 500"
    )
    .select_as()
    .await?;
    let parties: Vec<Party> = db::query!(
        "SELECT * FROM parties
         WHERE workspace_id = {ws_id}
         ORDER BY name ASC, id ASC
         LIMIT 500"
    )
    .select_as()
    .await?;
    let financial_accounts: Vec<FinancialAccount> = db::query!(
        "SELECT * FROM financial_accounts
         WHERE workspace_id = {ws_id}
         ORDER BY name ASC, id ASC
         LIMIT 200"
    )
    .select_as()
    .await?;

    Ok((
        rules,
        versions,
        simulation_summaries,
        accounts,
        parties,
        financial_accounts,
    ))
}

async fn load_rule_detail_data(
    ws_id: Uuid,
    rule_id: Uuid,
) -> laravel::Result<
    Option<(
        BusinessRule,
        Vec<BusinessRuleVersion>,
        Vec<BusinessRuleEvent>,
        Vec<BusinessRuleVersionApproval>,
        Vec<RuleSimulation>,
        Vec<RuleFeedbackProvenanceRow>,
    )>,
> {
    let rule: Option<BusinessRule> =
        db::query!("SELECT * FROM business_rules WHERE workspace_id = {ws_id} AND id = {rule_id}")
            .select_one_as()
            .await?;
    let Some(rule) = rule else {
        return Ok(None);
    };
    let versions: Vec<BusinessRuleVersion> = db::query!(
        "SELECT * FROM business_rule_versions
         WHERE workspace_id = {ws_id} AND rule_id = {rule_id}
         ORDER BY version_number DESC, id DESC"
    )
    .select_as()
    .await?;
    let events: Vec<BusinessRuleEvent> = db::query!(
        "SELECT * FROM business_rule_events
         WHERE workspace_id = {ws_id} AND rule_id = {rule_id}
         ORDER BY created_at DESC, id DESC
         LIMIT 100"
    )
    .select_as()
    .await?;
    let approvals: Vec<BusinessRuleVersionApproval> = db::query!(
        "SELECT * FROM business_rule_version_approvals
         WHERE workspace_id = {ws_id} AND rule_id = {rule_id}
         ORDER BY approved_at DESC, id DESC"
    )
    .select_as()
    .await?;
    let simulations: Vec<RuleSimulation> = db::query!(
        "SELECT rs.* FROM rule_simulations rs
         WHERE rs.workspace_id = {ws_id}
           AND EXISTS (
               SELECT 1
               FROM rule_evaluations re
               JOIN business_rule_versions rv
                 ON rv.workspace_id = re.workspace_id
                AND rv.id = re.rule_version_id
               WHERE re.workspace_id = rs.workspace_id
                 AND re.simulation_id = rs.id
                 AND rv.rule_id = {rule_id}
           )
         ORDER BY rs.created_at DESC, rs.id DESC
         LIMIT 20"
    )
    .select_as()
    .await?;
    let feedback_provenance: Vec<RuleFeedbackProvenanceRow> = db::query!(
        "SELECT p.rule_version_id, rv.version_number AS rule_version_number,
                rv.canonical_sha256 AS rule_canonical_sha256,
                p.feedback_event_id, p.position,
                e.ingestion_item_id, i.envelope_id, i.row_index, i.external_line_id,
                i.extraction_id, i.page, i.bbox,
                e.feedback_kind, e.polarity, e.action_family,
                e.pattern_description_normalized, e.direction, e.currency_code, e.target_kind, e.financial_account_id,
                e.prior_value, e.new_value, e.prior_source_type, e.prior_source,
                e.reason, e.actor_type, e.actor_user_id, e.correlation_id, e.feedback_sequence, e.created_at
         FROM business_rule_feedback_provenance p
         JOIN rule_feedback_events e
           ON e.workspace_id = p.workspace_id AND e.id = p.feedback_event_id
         JOIN business_rule_versions rv
           ON rv.workspace_id = p.workspace_id AND rv.id = p.rule_version_id
         JOIN ingestion_items i
           ON i.workspace_id = e.workspace_id AND i.id = e.ingestion_item_id
         WHERE p.workspace_id = {ws_id} AND p.rule_id = {rule_id}
         ORDER BY rv.version_number, p.position"
    )
    .select_as()
    .await?;

    Ok(Some((
        rule,
        versions,
        events,
        approvals,
        simulations,
        feedback_provenance,
    )))
}

fn editor_provenance(name: &str, action: &str) -> Value {
    json!({
        "action": action,
        "name": name.trim(),
        "surface": "structured_rule_editor",
    })
}

fn validate_editor_payload(name: &str, priority: i64, idempotency_key: &str) -> laravel::Result<()> {
    if name.trim().is_empty() || name.len() > 160 {
        laravel::abort!(422, "name must be 1 to 160 bytes");
    }
    if !(-1_000_000..=1_000_000).contains(&priority) {
        laravel::abort!(422, "priority must be between -1000000 and 1000000");
    }
    validate_idempotency_key(idempotency_key)
}

fn validate_idempotency_key(value: &str) -> laravel::Result<()> {
    if value.trim().is_empty() || value.len() > 256 {
        laravel::abort!(422, "idempotency_key must be 1 to 256 bytes");
    }
    Ok(())
}

fn rule_outcome_json(outcome: &crate::business_rules::BusinessRuleOutcome) -> Value {
    json!({
        "rule_id": outcome.rule_id,
        "version_id": outcome.version_id,
        "version_number": outcome.version_number,
        "status": outcome.status,
        "canonical_sha256": outcome.canonical_sha256,
        "idempotent_replay": outcome.idempotent_replay,
    })
}

fn simulation_outcome_json(outcome: &crate::business_rules::RuleSimulationOutcome) -> Value {
    json!({
        "simulation_id": outcome.simulation_id,
        "snapshot_sha256": outcome.snapshot_sha256,
        "evaluation_count": outcome.evaluation_count,
        "inert_preview": outcome.inert_preview,
        "idempotent_replay": outcome.idempotent_replay,
    })
}

fn simulation_freshness_str(freshness: SimulationFreshness) -> &'static str {
    match freshness {
        SimulationFreshness::Fresh => "fresh",
        SimulationFreshness::Expired => "expired",
        SimulationFreshness::Stale => "stale",
    }
}

fn business_rule_error_response(err: laravel::Error) -> laravel::Result<Response> {
    let message = err.to_string();
    let mapped = if message.contains("forbidden") {
        Some((StatusCode::FORBIDDEN, "business_rule_forbidden"))
    } else if message.contains("reserved_idempotency_namespace") {
        Some((
            StatusCode::UNPROCESSABLE_ENTITY,
            "business_rule_reserved_idempotency_namespace",
        ))
    } else if message.contains("idempotency_conflict") {
        Some((StatusCode::CONFLICT, "business_rule_idempotency_conflict"))
    } else if message.contains("not found") {
        Some((StatusCode::NOT_FOUND, "business_rule_not_found"))
    } else if message.contains("invalid lifecycle transition")
        || message.contains("invalid_transition")
        || message.contains("revision_in_flight")
        || message.contains("cannot edit")
        || message.contains("target_invalid")
        || message.contains("cannot enable")
    {
        Some((StatusCode::CONFLICT, "business_rule_lifecycle_conflict"))
    } else if message.contains("schema.")
        || message.contains("input.")
        || message.contains("limit.")
        || message.contains("invalid business rule")
        || message.contains("requires at least")
        || message.contains("exceeds maximum")
        || message.contains("duplicate")
        || message.contains("isolated single-version")
    {
        Some((StatusCode::UNPROCESSABLE_ENTITY, "business_rule_validation_failed"))
    } else {
        None
    };

    let Some((status, code)) = mapped else {
        return Err(err);
    };
    Ok((status, Json(json!({ "code": code, "message": message }))).into_response())
}
