import type { JsonValue } from '@/types/books';

export type RuleStatus =
    | 'learned'
    | 'suggested'
    | 'draft'
    | 'pending_approval'
    | 'approved'
    | 'enabled'
    | 'disabled'
    | 'rejected'
    | 'superseded'
    | (string & {});

export interface BusinessRule {
    id: string;
    workspace_id: string;
    owner_user_id: number | null;
    status: RuleStatus;
    rule_origin: 'imported' | 'template' | 'workspace' | (string & {});
    priority: number;
    provenance_summary: JsonValue;
    current_enabled_version_id: string | null;
    approved_version_id: string | null;
    approved_by: number | null;
    approved_at: string | null;
    revision_version_id: string | null;
    revision_status: string | null;
    lifecycle_version: number;
    creation_actor_type: string;
    creation_actor_user_id: number | null;
    agent_provenance: JsonValue | null;
    correlation_id: string;
    created_at: string;
    updated_at: string;
}

export interface BusinessRuleVersion {
    id: string;
    workspace_id: string;
    rule_id: string;
    version_number: number;
    canonical_ast_json: string;
    canonical_sha256: string;
    schema_version: number;
    evaluator_version: number;
    normalizer_version: number;
    rule_origin: string;
    priority: number;
    approval_metadata: JsonValue;
    actor_type: string;
    actor_user_id: number | null;
    agent_provenance: JsonValue | null;
    correlation_id: string;
    created_at: string;
}

export interface BusinessRuleEvent {
    id: string;
    rule_id: string;
    rule_version_id: string | null;
    actor_type: string;
    actor_user_id: number | null;
    event_type: string;
    previous_status: string | null;
    next_status: string | null;
    reason: string | null;
    metadata: JsonValue;
    correlation_id: string;
    created_at: string;
}

export interface BusinessRuleVersionApproval {
    id: string;
    rule_id: string;
    rule_version_id: string;
    approved_by: number;
    approved_at: string;
    approval_metadata: JsonValue;
    correlation_id: string;
}

export interface RuleSimulation {
    id: string;
    workspace_id: string;
    schema_version: number;
    evaluator_version: number;
    normalizer_version: number;
    workspace_timezone: string;
    workspace_currency: string;
    canonical_snapshot_json?: string;
    snapshot_sha256: string;
    input_rows_json: JsonValue;
    rule_snapshots_json: JsonValue;
    target_snapshots_json: JsonValue;
    inert_preview: boolean;
    expires_at: string;
    actor_type: string;
    actor_user_id: number | null;
    correlation_id: string;
    created_at: string;
}

export interface RuleSimulationSummary {
    rule_id: string;
    simulation_id: string;
    snapshot_sha256: string;
    expires_at: string;
    created_at: string;
    evaluation_count: number;
    match_count: number;
    no_match_count: number;
    conflict_count: number;
}

export interface RuleAccount {
    id: string;
    account_number: string;
    name: string;
    account_type: string;
    is_active: boolean;
}

export interface RuleParty {
    id: string;
    name: string;
    party_type: string;
    is_active: boolean;
}

export interface RuleFinancialAccount {
    id: string;
    account_id: string;
    name: string;
    institution_name: string | null;
    account_kind: string;
    currency_code: string;
    is_active: boolean;
}

export interface RuleIndexResponse {
    rules: BusinessRule[];
    versions: BusinessRuleVersion[];
    simulation_summaries: RuleSimulationSummary[];
    accounts: RuleAccount[];
    parties: RuleParty[];
    financial_accounts: RuleFinancialAccount[];
}

export interface RuleFeedbackProvenance {
    rule_version_id: string;
    rule_version_number: number;
    rule_canonical_sha256: string;
    feedback_event_id: string;
    position: number;
    ingestion_item_id: string;
    envelope_id: string;
    row_index: number;
    external_line_id: string | null;
    extraction_id: string | null;
    page: number | null;
    bbox: JsonValue | null;
    feedback_kind: string;
    polarity: string;
    action_family: string;
    pattern_description_normalized: string;
    direction: string;
    currency_code: string;
    target_kind: string;
    financial_account_id: string | null;
    prior_value: Record<string, JsonValue>;
    new_value: Record<string, JsonValue>;
    prior_source_type: string;
    prior_source: JsonValue;
    reason: string | null;
    actor_type: string;
    actor_user_id: number;
    correlation_id: string;
    feedback_sequence: number;
    created_at: string;
}

export interface RuleDetailResponse {
    rule: BusinessRule;
    versions: BusinessRuleVersion[];
    events: BusinessRuleEvent[];
    approvals: BusinessRuleVersionApproval[];
    simulations: RuleSimulation[];
    feedback_provenance: RuleFeedbackProvenance[];
}

export interface RuleEvaluationDetail {
    id: string;
    rule_version_id: string;
    ingestion_item_id: string;
    outcome: 'match' | 'no_match' | 'conflict' | (string & {});
    output_json: JsonValue;
    version_number: number;
    canonical_sha256: string;
    row_index: number;
    transaction_date: string;
    description: string;
    amount: string;
    currency_code: string;
    direction: string;
    ingestion_state: string;
    review_state: string;
    commit_state: string;
}

export interface RuleSimulationDetailResponse {
    simulation: RuleSimulation;
    freshness: 'fresh' | 'expired' | 'stale' | (string & {});
    evaluations: RuleEvaluationDetail[];
}

export interface RuleMutationOutcome {
    rule_id: string;
    version_id: string;
    version_number: number;
    status: string;
    canonical_sha256: string;
    idempotent_replay: boolean;
}

export interface RuleSimulationOutcome {
    simulation_id: string;
    snapshot_sha256: string;
    evaluation_count: number;
    inert_preview: boolean;
    idempotent_replay: boolean;
}
