export type WorkspaceRole = 'owner' | 'admin' | 'accountant' | 'bookkeeper' | 'viewer';

export const WORKSPACE_ROLES: readonly WorkspaceRole[] = [
    'owner',
    'admin',
    'accountant',
    'bookkeeper',
    'viewer',
] as const;

export interface AuthUser {
    id: string;
    name: string;
    email: string;
    avatar_url?: string | null;
}

export interface WorkspaceSummary {
    id: string;
    name: string;
    slug: string;
    functional_currency: string;
    timezone: string;
    role: WorkspaceRole;
    closed_through: string | null;
    has_accounts: boolean;
}

export type RealtimeEventName =
    | 'journal.posted'
    | 'journal.voided'
    | 'journal.amended'
    | 'reconciliation.updated'
    | 'reconciliation.finalized'
    | 'period.closed'
    | 'period.reopened'
    | 'account.updated'
    | 'category_mapping.updated'
    | 'member.updated';

export interface RealtimeConfig {
    channel: string;
    transport: 'reverb' | 'sse';
    endpoint?: string | null;
}

export interface FlashMessages {
    success?: string | null;
    error?: string | null;
    status?: string | null;
}

export interface SharedProps {
    [key: string]: unknown;
    auth: {
        user: AuthUser | null;
    };
    workspace: WorkspaceSummary | null;
    workspaces: WorkspaceSummary[];
    flash?: FlashMessages;
    status?: string | null;
    realtime?: RealtimeConfig | null;
    ai?: AiSharedProps | null;
}

export type AiCapability = 'text' | 'vision' | 'image_generation' | 'decision' | 'embeddings';

export interface AiSharedProps {
    capabilities: Record<AiCapability, boolean>;
}

export interface WorkspaceMember {
    id: string;
    user_id: string;
    name: string;
    email: string;
    role: WorkspaceRole;
    joined_at: string;
}

export interface WorkspaceInvitation {
    id: string;
    email: string;
    role: WorkspaceRole;
    status: 'pending' | 'accepted' | 'revoked' | 'expired';
    token?: string;
    invite_url?: string;
    expires_at: string;
    created_at: string;
    invited_by_name?: string | null;
}

export interface CategoryMappingItem {
    id: string;
    mapping_key: string;
    label: string;
    description: string;
    account_id: string | null;
    account_name?: string | null;
    account_number?: string | null;
    bir_income_category?: string | null;
    vat_classification?: string | null;
    is_vat_exempt?: boolean;
    default_atc_code?: string | null;
}

export interface AccountOptionSummary {
    id: string;
    account_number: string | null;
    name: string;
    account_type: string;
    subtype?: string | null;
}

export type AccountType =
    | 'asset'
    | 'liability'
    | 'equity'
    | 'revenue'
    | 'expense'
    | 'cost_of_revenue'
    | 'other_income'
    | 'other_expense';

export type AccountStatus = 'active' | 'inactive' | 'deactivated' | 'archived';

export type VatClassification = 'vatable' | 'vat_exempt' | 'zero_rated' | 'non_vat';

export interface BirTaxMetadata {
    bir_income_category?: string | null;
    vat_classification?: VatClassification | null;
    is_vat_exempt?: boolean;
    default_atc_code?: string | null;
}

export interface AccountConnection {
    name: string;
    logo_url?: string | null;
}

export interface AccountItem extends BirTaxMetadata {
    id: string;
    name: string;
    account_number?: string | null;
    description?: string | null;
    account_type: AccountType;
    subtype?: string | null;
    icon?: string | null;
    parent_id?: string | null;
    is_system?: boolean;
    is_active?: boolean;
    status?: AccountStatus;
    /** Exact decimal string in workspace functional currency (zero floats). */
    balance?: string | null;
    has_transactions?: boolean;
    transaction_count?: number;
    connections?: AccountConnection[];
    children?: AccountItem[];
}

export interface CoaPresetSummary {
    id: string;
    version: number;
    label: string;
    description: string;
    industries: readonly string[];
    account_count: number;
}

export interface CoaPresetCatalog {
    applied_preset_id: string | null;
    recommended_preset_id: string | null;
    industry?: string | null;
    presets: CoaPresetSummary[];
}

export interface CoaPresetPreview {
    preset_id: string;
    preset_label: string;
    plan_hash: string;
    is_noop: boolean;
    will_create: Array<{
        name: string;
        account_number: string;
        account_type: string;
        subtype: string | null;
        renumbered_from: string | null;
        synthesized_for: string | null;
    }>;
    will_reuse: Array<{ name: string; account_number: string | null; matched_by: string }>;
    will_fill_subtype: Array<{ name: string; subtype: string }>;
    will_map: Array<{ mapping_type: string; source_key: string; source: string }>;
    keeps_existing_mappings: number;
    conflicts: Array<{
        account_number: string;
        existing_account_type: string;
        preset_account_type: string;
    }>;
    warnings: string[];
}

export interface WebhookEndpointItem {
    id: string;
    workspace_id?: string;
    url: string;
    description?: string | null;
    events: string[];
    is_active: boolean;
    secret_set?: boolean;
    secret_last4?: string;
    secret_preview?: string | null;
    deleted_at?: string | null;
    last_delivered_at?: string | null;
    last_status_code?: number | null;
    created_at: string;
    updated_at?: string;
}

export interface WebhookDeliveryItem {
    id: string;
    workspace_id?: string;
    webhook_endpoint_id: string;
    event_name: string;
    status: string;
    attempt_count: number;
    last_http_status?: number | null;
    last_error?: string | null;
    next_retry_at?: string | null;
    delivered_at?: string | null;
    created_at: string;
    updated_at?: string;
}

export type TransactionType = 'pay_in' | 'pay_out' | 'transfer' | 'journal';

export type JournalStatus = 'draft' | 'posted' | 'void';

export interface PartyOption {
    id: string;
    name: string;
    party_type: string;
    tax_id?: string | null;
    email?: string | null;
}

export interface TaxCodeOption {
    id: string;
    code: string;
    name: string;
    tax_type: string;
    atc_code?: string | null;
    rate: string;
    vat_classification?: VatClassification | null;
    account_id?: string | null;
}

export interface DimensionOption {
    id: string;
    dimension_type: string;
    code: string;
    name: string;
}

export interface FinancialAccountOption {
    id: string;
    account_id: string;
    name: string;
    institution_name?: string | null;
    account_mask?: string | null;
    account_kind: string;
    currency_code: string;
}

export type JsonValue = string | number | boolean | null | JsonValue[] | { [key: string]: JsonValue };

export type IngestionEnvelopeState =
    | 'received'
    | 'normalizing'
    | 'normalized'
    | 'failed'
    | 'quarantined'
    | 'superseded'
    | 'removed'
    | (string & {});

export type IngestionItemState = 'normalized' | 'quarantined' | 'superseded' | 'removed' | (string & {});

export type IngestionReviewState =
    | 'unreviewed'
    | 'needs_review'
    | 'ready'
    | 'proposal_open'
    | 'staging_effect_applied'
    | 'rejected'
    | (string & {});

export type IngestionCommitState =
    | 'not_ready'
    | 'ready_to_commit'
    | 'commit_in_progress'
    | 'journal_draft_committed'
    | 'journal_post_committed'
    | 'statement_line_committed'
    | 'commit_failed'
    | 'commit_not_applicable'
    | (string & {});

export interface IngestionEnvelope {
    id: string;
    workspace_id: string;
    source_channel: string;
    target_kind: string;
    financial_account_id: string | null;
    source_connection_id: string | null;
    source_key: string;
    source_extraction_id: string | null;
    external_event_id: string | null;
    external_object_id: string | null;
    ingestion_idempotency_key: string;
    payload_sha256: string;
    normalized_payload_sha256: string | null;
    filename: string | null;
    content_type: string | null;
    byte_size: number | null;
    parser_version: string | null;
    extraction_version: string | null;
    model_version: string | null;
    normalization_version: string | null;
    semantic_input_mode: string | null;
    prompt_version: string | null;
    envelope_version: number;
    ingestion_state: IngestionEnvelopeState;
    quarantine_reason: string | null;
    superseded_by: string | null;
    removed_reason: string | null;
    created_by: number | null;
    correlation_id: string;
    created_at: string;
    updated_at: string;
}

export interface IngestionArtifactSummary {
    id: string;
    artifact_kind: string;
    storage_backend: string;
    sha256: string;
    content_type: string;
    byte_size: number;
    page_index: number | null;
    renderer_name: string | null;
    renderer_version: string | null;
    normalized_transform: JsonValue | null;
    retention_state: string;
    expires_at: string | null;
    purged_at: string | null;
    created_at: string;
}

export interface IngestionEvent {
    id: string;
    workspace_id: string;
    envelope_id: string;
    item_id: string | null;
    artifact_id: string | null;
    actor_type: string;
    actor_user_id: number | null;
    axis: string;
    event_type: string;
    previous_state: string | null;
    next_state: string | null;
    reason: string | null;
    metadata: JsonValue;
    correlation_id: string;
    created_at: string;
}

export interface IngestionDuplicateMetadata {
    schema?: string;
    duplicate_detected?: boolean;
    dedupe_hash?: string;
    strong_reference_normalized?: string | null;
    within_upload?: {
        dedupe_row_indexes?: number[];
        strong_reference_row_indexes?: number[];
    };
    existing_staging_matches?: Array<{
        item_id?: string;
        envelope_id?: string;
        match_type?: string;
    }>;
    existing_journal_match?: JsonValue;
}

export interface IngestionItem {
    id: string;
    workspace_id: string;
    envelope_id: string;
    row_index: number;
    external_line_id: string | null;
    transaction_date: string;
    description: string;
    description_normalized: string;
    reference: string | null;
    reference_normalized: string | null;
    strong_reference: string | null;
    amount: string;
    currency_code: string;
    direction: 'inflow' | 'outflow' | (string & {});
    payee_name: string | null;
    payee_normalized: string | null;
    confidence: string | null;
    extraction_id: string | null;
    page: number | null;
    bbox: JsonValue | null;
    dedupe_hash: string;
    duplicate_metadata: IngestionDuplicateMetadata;
    raw_payload: Record<string, JsonValue> | null;
    ingestion_state: IngestionItemState;
    review_state: IngestionReviewState;
    commit_state: IngestionCommitState;
    version: number;
    committed_journal_id: string | null;
    committed_journal_status: string | null;
    committed_entry_number: string | null;
    committed_statement_line_id: string | null;
    committed_reconciliation_id: string | null;
    commit_idempotency_key: string | null;
    commit_applied_at: string | null;
    commit_failure_reason: string | null;
    commit_source: string | null;
    created_by: number | null;
    correlation_id: string;
    created_at: string;
    updated_at: string;
}

export interface ExtractionEvidencePageSummary {
    page_index?: number;
    width?: number;
    height?: number;
    status?: string;
    has_png?: boolean;
    png_sha256?: string | null;
    has_page_result?: boolean;
    model?: string | null;
}

export interface ExtractionEvidenceCheck {
    name?: string;
    passed?: boolean;
    severity?: string;
    detail?: string | null;
}

export interface ExtractionEvidenceProvenance {
    schema_version?: string;
    status?: string;
    confidence?: string;
    model?: string | null;
    extraction_row_model?: string | null;
    extraction_row_source?: string;
    source?: string;
    extraction_row_prompt_version?: string | null;
    prompt_version?: string;
    semantic_input_mode?: string | null;
    text_normalization?: JsonValue;
    evidence_normalization?: JsonValue;
    pages?: ExtractionEvidencePageSummary[];
    checks?: ExtractionEvidenceCheck[];
    reasons?: string[];
    line_count?: number;
    hard_validation_errors?: string[];
    bounded_omissions?: string[];
    line_provenance_truncated?: boolean;
}

export interface ExtractionProvenanceDetail {
    extraction_id: string;
    evidence_state:
        | 'present'
        | 'artifact_missing'
        | 'artifact_purged'
        | 'artifact_bytes_missing'
        | 'artifact_unreadable'
        | (string & {});
    extraction_row: {
        status: string;
        source: string;
        model: string | null;
        prompt_version: string | null;
        error_recorded: boolean;
        created_at: string;
    } | null;
    envelope: {
        ingestion_state: IngestionEnvelopeState;
        quarantine_reason: string | null;
        semantic_input_mode: string | null;
        prompt_version: string | null;
        model_version: string | null;
        parser_version: string | null;
        extraction_version: string | null;
        normalization_version: string | null;
        payload_sha256: string;
        normalized_payload_sha256: string | null;
    };
    evidence_artifact: IngestionArtifactSummary | null;
    evidence: ExtractionEvidenceProvenance | null;
}

export interface IngestionEnvelopeDetail {
    envelope: IngestionEnvelope;
    artifacts: IngestionArtifactSummary[];
    events: IngestionEvent[];
    item_count: number;
    extraction_provenance: ExtractionProvenanceDetail | null;
}

export interface IngestionItemStagingAssignment {
    id: string;
    workspace_id: string;
    item_id: string;
    assigned_account_id: string | null;
    assigned_party_id: string | null;
    tags: JsonValue;
    assignment_version: number;
    created_at: string;
    updated_at: string;
}

export interface OpenProposalEffectProjection {
    proposal_item_id: string;
    proposal_id: string;
    payload_version_id: string;
    proposal_status: string;
    action_family: ProposalActionFamily;
    effect: Record<string, JsonValue>;
}

export interface IngestionItemDetail {
    item: IngestionItem;
    envelope: IngestionEnvelope | null;
    artifacts: IngestionArtifactSummary[];
    events: IngestionEvent[];
    staging_assignment: IngestionItemStagingAssignment | null;
    open_proposal_effects: OpenProposalEffectProjection[];
    extraction_provenance: ExtractionProvenanceDetail | null;
}

export interface ManualCsvValidationError {
    row_index: number | null;
    field: string | null;
    code: string;
    message: string;
}

export interface ManualCsvUploadResult {
    envelope_id: string;
    ingestion_state: IngestionEnvelopeState;
    idempotent_replay: boolean;
    item_count: number;
    validation_errors: ManualCsvValidationError[];
    payload_reuse_envelope_ids: string[];
    payload_reuse_truncated: boolean;
    payload_sha256: string;
    normalized_payload_sha256: string | null;
    parser_version: string;
    normalization_version: string;
}

export type RuleFeedbackActionFamily = 'assign_category' | 'assign_party' | 'add_tag';
export type RuleFeedbackPolarity = 'positive' | 'negative' | (string & {});
export type RuleFeedbackValue = Record<string, JsonValue>;

export interface RuleFeedbackEvent {
    id: string;
    ingestion_item_id: string;
    feedback_kind: 'manual_correction' | 'not_this' | 'proposal_rejection' | (string & {});
    polarity: RuleFeedbackPolarity;
    action_family: RuleFeedbackActionFamily;
    pattern_description_normalized?: string;
    direction?: string;
    currency_code?: string;
    target_kind?: string;
    financial_account_id: string | null;
    prior_value: RuleFeedbackValue;
    new_value: RuleFeedbackValue;
    prior_source_type: 'manual' | 'rule' | 'agent' | 'none' | (string & {});
    prior_source: JsonValue;
    feedback_group_key: string;
    target_value_sha256: string;
    reason?: string | null;
    actor_type?: string;
    actor_user_id?: number | null;
    correlation_id?: string;
    feedback_sequence?: number;
    created_at?: string;
}

export interface ItemFeedbackResponse {
    events: RuleFeedbackEvent[];
}

export interface LearnedRuleCandidateOutcome {
    rule_id: string;
    version_id: string;
    status: string;
    canonical_sha256: string;
    feedback_event_ids: string[];
}

export interface LearnedCandidateReference {
    rule_id: string;
    version_id: string;
    status: string;
    canonical_sha256: string;
}

export interface LearnedAggregationSummary {
    feedback_group_key: string;
    threshold: number;
    positive_item_count: number;
    negative_item_count: number;
    consensus_value: RuleFeedbackValue | null;
    conflict_values: RuleFeedbackValue[];
    candidate: LearnedCandidateReference | null;
    disposition: string;
    disposition_reason: string | null;
}

export interface ManualCorrectionOutcome {
    feedback: RuleFeedbackEvent;
    learned_rule: LearnedRuleCandidateOutcome | null;
    learned_candidate_disposition: string;
    aggregation: LearnedAggregationSummary;
    cancelled_proposal_ids: string[];
    commit_state_reset: boolean;
    commit_readiness_restored: boolean;
    idempotent_replay: boolean;
}

export interface ManualCorrectionResponse {
    outcome: ManualCorrectionOutcome;
}

export interface NegativeFeedbackOutcome {
    feedback: RuleFeedbackEvent;
    idempotent_replay: boolean;
}

export interface NegativeFeedbackResponse {
    outcome: NegativeFeedbackOutcome;
}

export interface RuleFeedbackGroupState {
    ingestion_item_id: string;
    feedback_event_id: string;
    polarity: RuleFeedbackPolarity;
    new_value: RuleFeedbackValue;
    feedback_sequence: number;
}

export interface RuleFeedbackGroupCandidateLink {
    rule_id: string;
    rule_version_id: string;
    version_number: number;
    status: string;
    canonical_sha256: string;
    feedback_event_count: number;
}

export interface RuleFeedbackGroupItemReference {
    id: string;
    row_index: number;
    description: string;
}

export interface RuleFeedbackGroupResponse {
    feedback_group_key: string;
    threshold: number;
    positive_item_count: number;
    negative_item_count: number;
    consensus_value: RuleFeedbackValue | null;
    conflict_values: RuleFeedbackValue[];
    latest_states: RuleFeedbackGroupState[];
    candidate_links: RuleFeedbackGroupCandidateLink[];
    item_references: RuleFeedbackGroupItemReference[];
    item_references_bounded: boolean;
    candidate_provenance_is_as_of_creation_snapshot: boolean;
    candidate_provenance_note: string;
}

export interface RejectProposalOutcome {
    proposal_id: string;
    status: string;
    feedback: RuleFeedbackEvent[];
    idempotent_replay: boolean;
}

export interface RejectProposalResponse {
    outcome: RejectProposalOutcome;
}

export type ProposalStatus =
    | 'draft'
    | 'pending_review'
    | 'approved'
    | 'rejected'
    | 'expired'
    | 'stale'
    | 'applying'
    | 'applied'
    | 'partially_applied'
    | 'failed'
    | 'cancelled'
    | 'superseded'
    | (string & {});

export type ProposalActionFamily =
    | 'assign_category'
    | 'assign_party'
    | 'add_tag'
    | 'route_review'
    | 'journal_commit'
    | 'statement_commit'
    | 'reconciliation_match'
    | (string & {});

export type ProposalItemOutcome =
    | 'applied'
    | 'skipped_already_applied'
    | 'validation_failed'
    | 'stale'
    | 'not_selected'
    | 'rejected_by_user'
    | 'expired'
    | 'cancelled'
    | 'superseded'
    | 'failed_internal'
    | (string & {});

export interface Proposal {
    id: string;
    workspace_id: string;
    proposal_type: string;
    status: ProposalStatus;
    active_payload_version_id: string;
    active_payload_sha256: string;
    base_state_sha256: string;
    expires_at: string | null;
    nonce: string | null;
    nonce_consumed_at: string | null;
    submitted_at: string | null;
    creation_idempotency_key: string;
    actor_type: 'user' | 'system' | 'agent' | 'job' | (string & {});
    actor_user_id: number | null;
    agent_provenance: {
        agent_name?: string;
        agent_version?: string;
        model_version?: string | null;
        invocation_id?: string | null;
    } | null;
    rule_version_id: string | null;
    simulation_id: string | null;
    approved_by: number | null;
    approved_at: string | null;
    approval_request_sha256: string | null;
    approval_idempotency_key: string | null;
    apply_token: string | null;
    apply_attempts: number;
    apply_lease_expires_at: string | null;
    apply_worker_id: string | null;
    apply_heartbeat_at: string | null;
    failure_reason: string | null;
    correlation_id: string;
    created_at: string;
    updated_at: string;
}

export interface ProposalItemSummary {
    proposal_id: string;
    item_count: number;
    open_item_count: number;
    applied_count: number;
    skipped_already_applied_count: number;
    validation_failed_count: number;
    stale_count: number;
    not_selected_count: number;
    failed_internal_count: number;
    action_families: string;
}

export interface ProposalListResponse {
    proposals: Proposal[];
    item_summaries: ProposalItemSummary[];
    read_window: {
        limit: number;
        truth: string;
    };
}

export interface ProposalPayloadVersionSummary {
    id: string;
    proposal_id: string;
    version_number: number;
    schema_version: string;
    payload_sha256: string;
    base_state_sha256: string;
    actor_type: string;
    actor_user_id: number | null;
    correlation_id: string;
    sealed_at: string | null;
    created_at: string;
}

export interface ProposalBaseStateItem {
    ingestion_item_id?: string;
    ingestion_state?: string;
    review_state?: string;
    commit_state?: string;
    version?: number;
    transaction_date?: string;
    amount?: string;
    currency_code?: string;
    direction?: string;
    staging_assignment?: {
        assigned_account_id?: string | null;
        assigned_party_id?: string | null;
        assignment_version?: number;
        tags?: string[];
    } | null;
    [key: string]: JsonValue | undefined;
}

export interface ProposalDetailItem {
    proposal_item_id: string;
    payload_version_id: string;
    ingestion_item_id: string;
    action_family: ProposalActionFamily;
    effect: Record<string, JsonValue>;
    base_entity_refs: Record<string, JsonValue>;
    open_status: 'pending_review' | 'approved' | 'applying' | null;
    outcome_status: ProposalItemOutcome | null;
    outcome_reason: string | null;
    envelope_id: string;
    row_index: number;
    transaction_date: string;
    description: string;
    description_normalized: string;
    payee_name: string | null;
    amount: string;
    currency_code: string;
    direction: 'inflow' | 'outflow' | (string & {});
    ingestion_state: IngestionItemState;
    review_state: IngestionReviewState;
    commit_state: IngestionCommitState;
    item_version: number;
    envelope_source_channel: string;
    envelope_target_kind: string;
    envelope_filename: string | null;
    envelope_financial_account_id: string | null;
    envelope_version: number;
    assigned_account_id: string | null;
    assigned_party_id: string | null;
    assignment_tags: string[] | null;
    assignment_version: number | null;
    base_state: ProposalBaseStateItem | null;
}

export interface ProposalEvent {
    id: string;
    workspace_id: string;
    proposal_id: string;
    payload_version_id: string | null;
    proposal_item_id: string | null;
    actor_type: string;
    actor_user_id: number | null;
    event_type: string;
    previous_status: string | null;
    next_status: string | null;
    reason: string | null;
    metadata: Record<string, JsonValue>;
    correlation_id: string;
    created_at: string;
}

export interface ProposalEffectApplication {
    id: string;
    proposal_item_id: string;
    ingestion_item_id: string;
    action_family: ProposalActionFamily;
    effect: Record<string, JsonValue>;
    apply_token: string;
    attempt: number;
    chunk_index: number;
    outcome_status: ProposalItemOutcome;
    outcome_reason: string | null;
    metadata: Record<string, JsonValue>;
    actor_type: string;
    actor_user_id: number | null;
    correlation_id: string;
    created_at: string;
}

export interface ProposalAccount {
    id: string;
    account_number: string | null;
    name: string;
    account_type: string;
    normal_balance: string;
    currency_code: string;
    is_active: boolean;
}

export interface ProposalParty {
    id: string;
    name: string;
    party_type: string;
    is_active: boolean;
}

export interface ProposalActor {
    id: number;
    name: string;
    email: string;
}

export interface ProposalRuleGenerationBatchSummary {
    id: string;
    generation_fingerprint_sha256: string;
    actor_type: string;
    actor_user_id: number | null;
    correlation_id: string;
    created_at: string;
}

export interface ProposalRuleProvenance {
    proposal_item_id: string;
    payload_version_id: string;
    rule_proposal_item_id: string;
    rule_id: string;
    rule_name: string | null;
    rule_source: string | null;
    rule_status: string;
    rule_origin: string;
    rule_version_id: string;
    rule_version_number: number;
    rule_canonical_sha256: string;
    rule_evaluation_id: string;
    evaluation_outcome: string;
    evaluation_input_sha256: string | null;
    evaluation_created_at: string;
    canonical_provenance_sha256: string;
    rule_proposal_actor_type: string;
    rule_proposal_actor_user_id: number | null;
    rule_proposal_correlation_id: string;
    rule_proposal_created_at: string;
    rule_effect_application_id: string | null;
    proposal_effect_application_id: string | null;
    application_canonical_provenance_sha256: string | null;
    application_actor_type: string | null;
    application_actor_user_id: number | null;
    application_correlation_id: string | null;
    application_created_at: string | null;
}

export interface ProposalDetailResponse {
    proposal: Proposal;
    payload_version: ProposalPayloadVersionSummary | null;
    items: ProposalDetailItem[];
    events: ProposalEvent[];
    applications: ProposalEffectApplication[];
    rule_provenance: ProposalRuleProvenance[];
    rule_generation_batch: ProposalRuleGenerationBatchSummary | null;
    accounts: ProposalAccount[];
    parties: ProposalParty[];
    actors: ProposalActor[];
}

export interface ProposalApprovalOutcome {
    proposal_id: string;
    payload_version_id: string;
    status: ProposalStatus;
    mode: 'synchronous' | 'asynchronous' | (string & {});
    apply_token: string | null;
    selected_count: number;
    applied_count: number;
    skipped_already_applied_count: number;
    validation_failed_count: number;
    stale_count: number;
    not_selected_count: number;
    idempotent_replay: boolean;
}

export interface ProposalApprovalResponse {
    outcome: ProposalApprovalOutcome;
}

export interface JournalLineItem {
    id?: string;
    line_number: number;
    account_id: string;
    account_name?: string | null;
    account_number?: string | null;
    account_type?: AccountType | null;
    description?: string | null;
    debit: string;
    credit: string;
    currency_code: string;
    exchange_rate: string;
    foreign_debit: string;
    foreign_credit: string;
    party_id?: string | null;
    party_name?: string | null;
    tax_code_id?: string | null;
    tax_code_label?: string | null;
    dimension_id?: string | null;
    dimension_name?: string | null;
}

export interface JournalEntrySummary {
    id: string;
    entry_number: string;
    entry_date: string;
    transaction_type: TransactionType;
    status: JournalStatus;
    description: string;
    reference?: string | null;
    currency_code: string;
    party_id?: string | null;
    party_name?: string | null;
    total_debit: string;
    total_credit: string;
    functional_total_debit?: string;
    functional_total_credit?: string;
    line_count: number;
    reverses_journal_id?: string | null;
    reversed_by_journal_id?: string | null;
    posted_at?: string | null;
    voided_at?: string | null;
    lines?: JournalLineItem[];
}

export interface JournalEntryDetail extends JournalEntrySummary {
    reverses_entry_number?: string | null;
    reversed_by_entry_number?: string | null;
    idempotency_key?: string | null;
    created_at?: string;
    updated_at?: string;
    lines: JournalLineItem[];
}

export type ReconciliationStatus = 'in_progress' | 'completed' | 'cancelled';

export interface StatementLineItem {
    id: string;
    reconciliation_id: string;
    transaction_date: string;
    description: string;
    reference?: string | null;
    amount: string;
    external_id?: string | null;
    status?: 'unmatched' | 'matched' | 'ignored' | (string & {});
    /** Optional normalized [ymin, xmin, ymax, xmax] bounding box in 0..1000 coordinates */
    bbox?: [number, number, number, number] | null;
    /** Optional 0-indexed statement page number */
    page?: number | null;
}

export interface StatementLineBoundingBoxItem {
    statement_line_id: string;
    bbox: [number, number, number, number];
    page: number;
    label?: string;
    amount?: string;
}

export interface ReconciliationMatchItem {
    id: string;
    reconciliation_id: string;
    statement_line_id: string;
    journal_line_id: string;
    matched_amount: string;
    matched_by?: string | null;
    created_at?: string;
}

export interface ReconciliationLedgerLine {
    journal_line_id: string;
    journal_id: string;
    entry_number: string;
    entry_date: string;
    description: string;
    reference?: string | null;
    party_name?: string | null;
    debit: string;
    credit: string;
    signed_amount: string;
}

export interface ReconciliationSummary {
    id: string;
    financial_account_id: string;
    financial_account_name: string;
    account_kind: string;
    currency_code: string;
    statement_start_date: string;
    statement_end_date: string;
    statement_ending_balance: string;
    cleared_balance?: string;
    difference?: string;
    status: ReconciliationStatus;
    matched_count?: number;
    statement_line_count?: number;
    matched_line_count?: number;
    unmatched_line_count?: number;
    has_statement_document?: boolean;
    completed_at?: string | null;
}

export type MatchSuggestionReasonCode =
    | 'exact_amount'
    | 'exact_date'
    | 'near_date'
    | 'window_date'
    | 'reference_match'
    | 'party_match'
    | 'description_match'
    | 'past_behavior';

export interface MatchSuggestionReason {
    code: MatchSuggestionReasonCode;
    label: string;
}

export interface MatchSuggestion {
    statement_line_id: string;
    journal_line_id: string;
    confidence: 'high' | 'medium' | 'low';
    score: number;
    exact_match: boolean;
    reasons: MatchSuggestionReason[];
}

export type ReconciliationExceptionKind = 'missing_in_books' | 'possible_duplicate' | 'date_mismatch';

export interface SuggestedTransactionPrefill {
    entry_date: string;
    amount: string;
    description: string;
    reference: string | null;
    financial_account_id: string;
}

export interface ReconciliationException {
    id: string;
    kind: ReconciliationExceptionKind;
    severity: 'warning' | 'error';
    statement_line_id: string;
    journal_line_id: string | null;
    title: string;
    detail: string;
    date_diff_days: number | null;
    suggested_transaction: SuggestedTransactionPrefill | null;
}

export interface AutoMatchResult {
    matched_count: number;
    skipped_count: number;
    matches: Array<{
        id: string;
        statement_line_id: string;
        journal_line_id: string;
        matched_amount: string;
    }>;
}

export type StatementExtractionStatus = 'processing' | 'completed' | 'rejected' | 'failed';

export type StatementExtractionSource = 'vision' | 'text_layer' | 'csv' | 'seeded';

export type StatementExtractionDocumentType =
    | 'bank_statement'
    | 'credit_card_statement'
    | 'screenshot'
    | 'table_or_chart'
    | 'invoice'
    | 'receipt'
    | 'other';

export interface StatementExtractionClassification {
    is_statement: boolean;
    document_type: StatementExtractionDocumentType | null;
    score: number;
}

export interface StatementExtractionAccount {
    institution_name: string | null;
    account_name: string | null;
    account_mask_last4: string | null;
    currency_code: string | null;
    financial_account_id: string | null;
    financial_account_name: string | null;
}

export interface StatementExtractionPeriod {
    start: string | null;
    end: string | null;
    derived_from_lines: boolean;
}

export interface StatementExtractionBalances {
    opening: string | null;
    closing: string | null;
    total_credits: string | null;
    total_debits: string | null;
}

export interface StatementExtractionPage {
    index: number;
    width: number;
    height: number;
    read: boolean;
}

export interface StatementExtractedLine {
    page: number;
    bbox: [number, number, number, number] | null;
    transaction_date: string;
    description: string;
    reference: string | null;
    amount: string;
    running_balance: string | null;
    confidence: number;
    flags: string[];
}

export interface StatementExtractionCheck {
    name: string;
    passed: boolean;
    severity: 'error' | 'warning';
    detail: string | null;
}

export interface StatementExtraction {
    status: StatementExtractionStatus;
    source: StatementExtractionSource;
    model: string | null;
    prompt_version: string;
    confidence: 'none' | 'low' | 'medium' | 'high';
    classification: StatementExtractionClassification;
    account: StatementExtractionAccount;
    period: StatementExtractionPeriod;
    balances: StatementExtractionBalances;
    pages: StatementExtractionPage[];
    lines: StatementExtractedLine[];
    checks: StatementExtractionCheck[];
    reasons: string[];
}

export interface StatementExtractionResponse {
    extraction_id: string;
    status: StatementExtractionStatus;
    reconciliation_id: string | null;
    extraction: StatementExtraction | null;
}

export interface SmartUploadProbeResult {
    extraction_id: string | null;
    extraction: StatementExtraction | null;
    extraction_reused: boolean;
    detected_financial_account_id: string | null;
    detected_financial_account_name: string | null;
    detected_year: number | null;
    detected_month: number | null;
    statement_start_date: string | null;
    statement_end_date: string | null;
    statement_ending_balance: string | null;
    existing_reconciliation_id: string | null;
    existing_reconciliation_status: ReconciliationStatus | null;
    confidence: 'high' | 'medium' | 'low' | 'none';
    reasons: string[];
}

export interface SmartUploadCommitResult extends AutoMatchResult {
    reconciliation_id: string;
    created: boolean;
    redirect_url: string;
    extraction_id?: string;
    extraction?: StatementExtraction | null;
}

export interface ReconciliationCommentItem {
    id: string;
    reconciliation_id: string;
    user_id: number;
    user_name: string;
    user_email: string;
    body: string;
    statement_line_id?: string | null;
    created_at: string;
    updated_at: string;
}

export interface ReconciliationDetail extends ReconciliationSummary {
    opening_balance: string;
    statement_lines: StatementLineItem[];
    ledger_lines: ReconciliationLedgerLine[];
    matches: ReconciliationMatchItem[];
    statement_preview_image_url?: string | null;
    statement_page_image_urls?: string[];
    statement_page_count?: number;
    statement_document_url?: string | null;
    statement_line_bounding_boxes?: StatementLineBoundingBoxItem[];
    match_suggestions?: MatchSuggestion[];
    exceptions?: ReconciliationException[];
}

export type WorkspaceRealtimeEvent =
    | 'journal.posted'
    | 'journal.voided'
    | 'journal.amended'
    | 'reconciliation.updated'
    | 'reconciliation.finalized'
    | 'period.closed'
    | 'period.reopened'
    | 'account.updated'
    | 'category_mapping.updated'
    | 'member.updated';

export type FinancialReportTab = 'trial-balance' | 'profit-loss' | 'balance-sheet' | 'general-ledger' | 'cash-flow';

export interface ReportAccountLine {
    account_id: string;
    code: string;
    name: string;
    account_type: AccountType;
    subtype?: string | null;
    amount: string;
    debit?: string;
    credit?: string;
}

export interface TrialBalanceReport {
    as_of: string;
    rows: Array<{
        account_id: string;
        code: string;
        name: string;
        account_type: AccountType;
        debit: string;
        credit: string;
        net_balance: string;
    }>;
    total_debit: string;
    total_credit: string;
}

export interface ProfitLossReport {
    from: string;
    to: string;
    revenue: ReportAccountLine[];
    total_revenue: string;
    cost_of_goods_sold: ReportAccountLine[];
    total_cogs: string;
    gross_profit: string;
    operating_expenses: ReportAccountLine[];
    total_operating_expenses: string;
    other_income_expense?: ReportAccountLine[];
    total_other?: string;
    net_income: string;
}

export interface BalanceSheetReport {
    as_of: string;
    assets: ReportAccountLine[];
    total_assets: string;
    liabilities: ReportAccountLine[];
    total_liabilities: string;
    equity: ReportAccountLine[];
    retained_earnings?: string;
    current_period_net_income?: string;
    total_equity: string;
    total_liabilities_and_equity: string;
}

export interface GeneralLedgerAccountGroup {
    account_id: string;
    code: string;
    name: string;
    account_type: AccountType;
    opening_balance: string;
    closing_balance: string;
    entries: Array<{
        line_id?: string;
        journal_id: string;
        entry_number: string;
        entry_date: string;
        description: string;
        reference?: string | null;
        debit: string;
        credit: string;
        running_balance: string;
    }>;
}

export interface GeneralLedgerReport {
    from: string;
    to: string;
    accounts: GeneralLedgerAccountGroup[];
}

export interface CashFlowSection {
    label: string;
    items: Array<{ label: string; amount: string }>;
    total: string;
}

export interface CashFlowReport {
    from: string;
    to: string;
    operating: CashFlowSection;
    investing: CashFlowSection;
    financing: CashFlowSection;
    net_change_in_cash: string;
    beginning_cash: string;
    ending_cash: string;
}

export interface DashboardRecentTransaction {
    id: string;
    entry_number: string;
    entry_date: string;
    description: string;
    type: TransactionType;
    status: JournalStatus;
    amount: string;
    foreign_amount?: string;
    currency_code: string;
}

export interface DashboardSummaryData {
    cash_on_hand: string;
    mtd_net_income: string;
    mtd_revenue: string;
    mtd_expenses: string;
    draft_journal_count: number;
    in_progress_reconciliations: number;
    recent_transactions: DashboardRecentTransaction[];
}

export type PartyType = 'customer' | 'vendor' | 'employee' | 'other';

export interface PartyItem {
    id: string;
    name: string;
    party_type: PartyType;
    tax_id?: string | null;
    email?: string | null;
    phone?: string | null;
    address?: string | null;
    is_active: boolean;
}

export type DimensionType = 'department' | 'location' | 'class' | 'project';

export interface DimensionItem {
    id: string;
    dimension_type: DimensionType;
    code: string;
    name: string;
    is_active: boolean;
}

export interface ExchangeRateItem {
    id: string;
    from_currency: string;
    to_currency: string;
    rate: string;
    effective_date: string;
    source: 'manual' | 'api' | (string & {});
}

export interface TaxIncomeSource {
    bir_income_category: string;
    vat_classification: string;
    is_vat_exempt: boolean;
    atc_code?: string | null;
    gross_amount: string;
}

export interface TaxCodeAggregate {
    tax_code_id: string;
    code: string;
    name: string;
    tax_type: string;
    atc_code?: string | null;
    rate: string;
    party_tin?: string | null;
    net_tax_amount: string;
}

export interface TaxControlDelta {
    source_key: string;
    account_id: string;
    account_number: string;
    account_name: string;
    period_delta: string;
}

export interface TaxSummaryReport {
    workspace_id: string;
    workspace_name: string;
    tin?: string | null;
    currency_code: string;
    period_start: string;
    period_end: string;
    income_sources: TaxIncomeSource[];
    tax_code_aggregates: TaxCodeAggregate[];
    creditable_withholdings: string;
    ewt_payable_total: string;
    output_vat_total: string;
    input_vat_total: string;
    net_vat_payable: string;
    control_account_deltas: TaxControlDelta[];
}

export interface WorkspaceApiTokenItem {
    id: string;
    workspace_id?: string;
    name: string;
    token_last4: string;
    scopes: string[];
    last_used_at?: string | null;
    revoked_at?: string | null;
    created_at: string;
}

export type TimeGranularity = 'day' | 'week' | 'month' | 'quarter';

export interface CategorySummaryBucket {
    label: string;
    start: string;
    end: string;
    value: string;
    transaction_count: number;
}

export interface CategorySummary {
    granularity: TimeGranularity;
    buckets: CategorySummaryBucket[];
    total_amount: string;
}

export interface CategoryTransactionRow {
    id: string;
    line_group_id: string;
    entry_date: string;
    entry_number: string;
    description: string;
    reference: string | null;
    party_name: string | null;
    category_id: string;
    category_name: string;
    department_name: string | null;
    source: string;
    creator_name: string | null;
    creator_initials: string | null;
    total_amount: string;
}

export interface ChildCategoryStat {
    count: number;
    balance: string;
}

export interface ChildCategoryMonthPoint {
    year: number;
    month: number;
    value: string;
    signed_value: string;
    count: number;
}

export interface AccountComment {
    id: string;
    account_id: string;
    user_id: number;
    author_name: string;
    author_email: string;
    body: string;
    created_at: string;
    updated_at: string;
}

export interface AccountTreeNode extends AccountItem {
    children: AccountTreeNode[];
}

export interface CategoryDetailPageProps {
    can_manage_coa?: boolean;
    can_comment?: boolean;
    category: AccountItem | null;
    parent: AccountItem | null;
    children: AccountTreeNode[];
    date_range: { from: string; to: string };
    include_children: boolean;
    summary: CategorySummary | null;
    transactions: CategoryTransactionRow[];
    child_stats: Record<string, ChildCategoryStat>;
    child_time_series: Record<string, ChildCategoryMonthPoint[]>;
    comments: AccountComment[];
}

export interface LedgerRowData {
    id: string;
    line_id?: string | null;
    entry_number: string;
    reference: string | null;
    entry_date: string;
    transaction_type: string;
    description: string;
    status: JournalStatus | 'voided';
    source: string;
    is_matched: boolean;
    party_id: string | null;
    party_name: string | null;
    category_account_id: string | null;
    category_name: string | null;
    department_id: string | null;
    department_name: string | null;
    location_id: string | null;
    location_name: string | null;
    created_by_name: string | null;
    created_by_initials?: string | null;
    line_count: number;
    debit: string;
    credit: string;
    foreign_debit?: string | null;
    foreign_credit?: string | null;
    running_balance: string | null;
    currency_code: string;
    functional_total_debit: string | null;
}

export interface LedgerAccountBalance {
    balance: string;
    count: number;
}

export interface LedgerAccountGroup {
    account_id: string;
    account_number: string | null;
    account_name: string;
    account_type: string;
    account_subtype?: string | null;
    parent_path: string[];
    balance: string;
    transaction_count: number;
    transactions: LedgerRowData[];
    has_more: boolean;
}

export interface LedgerIndexPageProps {
    can_draft?: boolean;
    can_create?: boolean;
    can_edit?: boolean;
    can_delete?: boolean;
    can_post?: boolean;
    can_void?: boolean;
    can_close_period?: boolean;
    can_manage_close?: boolean;
    date_range?: { from: string; to: string };
    closed_through_date?: string | null;
    accounts?: AccountItem[];
    parties?: PartyItem[];
    departments?: DimensionItem[];
    locations?: DimensionItem[];
    account_balances?: Record<string, LedgerAccountBalance>;
    rows?: LedgerRowData[];
    opening_balance?: string | null;
    groups?: LedgerAccountGroup[];
    entries?: JournalEntrySummary[];
    initialView?: 'ledger' | 'general_ledger';
}

export function workspacePath(slug: string, path = ''): string {
    const clean = path.startsWith('/') ? path : path ? `/${path}` : '';
    return `/w/${slug}${clean}`;
}

export function canManageWorkspace(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin';
}

export function canClosePeriod(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}

export function canReopenPeriod(role: WorkspaceRole | undefined): boolean {
    return role === 'owner';
}

export function canReconcile(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant' || role === 'bookkeeper';
}

export function canPostJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}

export function canDraftJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant' || role === 'bookkeeper';
}

export function canManageAccounts(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}
