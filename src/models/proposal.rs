use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde_json::Value;

#[model]
pub struct IngestionItemStagingAssignment {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub item_id: Uuid,
    pub assigned_account_id: Option<Uuid>,
    pub assigned_party_id: Option<Uuid>,
    pub tags: Value,
    pub assignment_version: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Proposal {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_type: String,
    pub status: String,
    pub active_payload_version_id: Uuid,
    pub active_payload_sha256: String,
    pub base_state_sha256: String,
    pub expires_at: Option<Timestamp>,
    pub nonce: Option<Uuid>,
    pub nonce_consumed_at: Option<Timestamp>,
    pub submitted_at: Option<Timestamp>,
    pub creation_idempotency_key: String,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub agent_provenance: Option<Value>,
    pub rule_version_id: Option<Uuid>,
    pub simulation_id: Option<Uuid>,
    pub approved_by: Option<i64>,
    pub approved_at: Option<Timestamp>,
    pub approval_request_sha256: Option<String>,
    pub approval_idempotency_key: Option<String>,
    pub apply_token: Option<Uuid>,
    pub apply_attempts: i32,
    pub apply_lease_expires_at: Option<Timestamp>,
    pub apply_worker_id: Option<Uuid>,
    pub apply_heartbeat_at: Option<Timestamp>,
    pub failure_reason: Option<String>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct ProposalPayloadVersion {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub version_number: i32,
    pub schema_version: String,
    pub canonical_payload_json: String,
    pub payload_sha256: String,
    pub canonical_base_state_json: String,
    pub base_state_sha256: String,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub sealed_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[model]
pub struct ProposalItem {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub payload_version_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub effect: Value,
    pub base_entity_refs: Value,
    pub open_status: Option<String>,
    pub outcome_status: Option<String>,
    pub outcome_reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct ProposalOperationIdempotency {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub operation: String,
    pub idempotency_key: String,
    pub canonical_request_json: String,
    pub result_json: Value,
    pub created_at: Timestamp,
}

#[model]
pub struct ProposalEvent {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub payload_version_id: Option<Uuid>,
    pub proposal_item_id: Option<Uuid>,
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
pub struct ProposalEffectApplication {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub proposal_id: Uuid,
    pub proposal_item_id: Uuid,
    pub payload_version_id: Uuid,
    pub ingestion_item_id: Uuid,
    pub action_family: String,
    pub effect: Value,
    pub apply_token: Uuid,
    pub attempt: i32,
    pub chunk_index: i32,
    pub idempotency_key: String,
    pub outcome_status: String,
    pub outcome_reason: Option<String>,
    pub metadata: Value,
    pub actor_type: String,
    pub actor_user_id: Option<i64>,
    pub correlation_id: Uuid,
    pub created_at: Timestamp,
}
