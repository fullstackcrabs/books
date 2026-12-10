use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde_json::Value;

#[model]
pub struct BusinessRule {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub owner_user_id: Option<i64>,
    pub status: String,
    pub rule_origin: String,
    pub priority: i64,
    pub provenance_summary: Value,
    pub current_enabled_version_id: Option<Uuid>,
    pub approved_version_id: Option<Uuid>,
    pub approved_by: Option<i64>,
    pub approved_at: Option<Timestamp>,
    pub revision_version_id: Option<Uuid>,
    pub revision_status: Option<String>,
    pub lifecycle_version: i32,
    pub creation_actor_type: String,
    pub creation_actor_user_id: Option<i64>,
    pub agent_provenance: Option<Value>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct BusinessRuleVersion {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_id: Uuid,
    pub version_number: i32,
    pub canonical_ast_json: String,
    pub canonical_sha256: String,
    pub schema_version: i64,
    pub evaluator_version: i64,
    pub normalizer_version: i64,
    pub rule_origin: String,
    pub priority: i64,
    pub approval_metadata: Value,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub agent_provenance: Option<Value>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct BusinessRuleVersionApproval {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_id: Uuid,
    pub rule_version_id: Uuid,
    pub approved_by: i64,
    pub approved_at: Timestamp,
    pub approval_metadata: Value,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct BusinessRuleOperationIdempotency {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_id: Option<Uuid>,
    pub operation: String,
    pub idempotency_key: String,
    pub canonical_request_json: String,
    pub result_json: Value,
    pub created_at: Timestamp,
}

#[model]
pub struct BusinessRuleEvent {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_id: Uuid,
    pub rule_version_id: Option<Uuid>,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub event_type: String,
    pub previous_status: Option<String>,
    pub next_status: Option<String>,
    pub reason: Option<String>,
    pub metadata: Value,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct RuleSimulation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub schema_version: i64,
    pub evaluator_version: i64,
    pub normalizer_version: i64,
    pub workspace_timezone: String,
    pub workspace_currency: String,
    pub canonical_snapshot_json: String,
    pub snapshot_sha256: String,
    pub input_rows_json: Value,
    pub rule_snapshots_json: Value,
    pub target_snapshots_json: Value,
    pub inert_preview: bool,
    pub expires_at: Timestamp,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct RuleEvaluation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub simulation_id: Option<Uuid>,
    pub rule_version_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub outcome: String,
    pub output_json: Value,
    pub schema_version: i64,
    pub evaluator_version: i64,
    pub normalizer_version: i64,
    pub evaluation_input_json: Option<Value>,
    pub evaluation_input_sha256: Option<String>,
    pub created_at: Timestamp,
}

#[model]
pub struct RuleGenerationBatch {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub idempotency_key: String,
    pub generation_fingerprint_sha256: String,
    pub canonical_request_json: String,
    pub result_json: Value,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct RuleProposalItem {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_evaluation_id: Uuid,
    pub rule_version_id: Uuid,
    pub proposal_id: Uuid,
    pub proposal_item_id: Uuid,
    pub payload_version_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub intended_diff_json: Value,
    pub canonical_provenance_sha256: String,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}

#[model]
pub struct RuleEffectApplication {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub rule_proposal_item_id: Uuid,
    pub rule_evaluation_id: Uuid,
    pub rule_version_id: Uuid,
    pub proposal_id: Uuid,
    pub proposal_item_id: Uuid,
    pub payload_version_id: Uuid,
    pub proposal_effect_application_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub canonical_provenance_sha256: String,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}
