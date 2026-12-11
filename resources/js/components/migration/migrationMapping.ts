export type MigrationDecisionType = 'create_new' | 'reuse_existing' | 'quarantine' | 'reject';

export interface MigrationCollisionCandidate {
    id: string;
    active: boolean;
    exact: boolean;
    exact_unique_key_conflict?: boolean;
    strong_key: boolean;
    matched_fields: string[];
    summary: unknown;
}

export interface MigrationMapping {
    state_id: string;
    mapping_id: string;
    root_batch_id: string;
    introduced_batch_id: string;
    subject_type: string;
    subject_key: string;
    subject_object_identity_id: string | null;
    source_display_metadata: Record<string, any>;
    dependency_input_json: Record<string, any>;
    dependency_input_sha256: string;
    proposed_target_type: string | null;
    proposed_target_id: string | null;
    decision_action: string | null;
    status: string;
    mapping_version: number;
    confidence_basis_points: number | null;
    evidence_metadata: Record<string, any>;
    resolution_reason: string | null;
    decisions?: MigrationMappingDecision[];
}

export interface MigrationMappingDecision {
    id: string;
    decision_sha256: string;
    decision_type: string;
    decision_target_type: string | null;
    decision_target_id: string | null;
    target_diff_json: Record<string, any> | null;
    actor_capability: string;
    signed_off_by: number;
    signed_off_at: string | null;
    accountant_note_sha256: string | null;
}

export interface SignoffOption {
    value: MigrationDecisionType;
    label: string;
    description: string;
    enabled: boolean;
    disabledReason?: string;
    warningReason?: string;
}

export const MIGRATION_STATUS_LABELS: Record<string, string> = {
    proposed: 'Proposal only',
    needs_review: 'Needs explicit review',
    approved: 'Signed off — approved',
    rejected: 'Signed off — rejected/quarantined',
    stale_requires_reapproval: 'Stale — reapproval required',
};

export function mappingStatusLabel(status: string): string {
    return MIGRATION_STATUS_LABELS[status] ?? status.replaceAll('_', ' ');
}

export function migrationSubjectLabel(
    mapping: Pick<MigrationMapping, 'subject_type' | 'source_display_metadata'>,
): string {
    const attrs = mapping.source_display_metadata?.proposed_target_attributes ?? {};
    const dependency = mapping.source_display_metadata ?? {};
    const candidates = [attrs.name, attrs.code, attrs.account_number, attrs.currency_code, dependency.object_type];
    const value = candidates.find((item) => typeof item === 'string' && item.trim().length > 0);
    return typeof value === 'string' ? value : 'Unnamed source object';
}

export function mappingProposalSummary(mapping: MigrationMapping): string {
    if (mapping.decision_action === 'reuse_existing' && mapping.proposed_target_id) {
        return 'Proposed reuse of an existing Books target';
    }
    if (mapping.decision_action === 'create_new') {
        return mapping.subject_type === 'currency'
            ? 'Proposed currency policy evidence'
            : 'Proposed creation of a new Books target later';
    }
    if (mapping.decision_action === 'quarantine') return 'Proposed quarantine';
    return 'No target proposal';
}

export function mappingExceptionReasons(mapping: MigrationMapping): string[] {
    const evidence = mapping.evidence_metadata ?? {};
    const reasons: string[] = [];
    if (typeof mapping.resolution_reason === 'string' && mapping.resolution_reason.trim()) {
        reasons.push(mapping.resolution_reason);
    }
    const missing = Array.isArray(evidence.missing_required_fields) ? evidence.missing_required_fields : [];
    if (missing.length > 0) reasons.push(`Missing required source field(s): ${missing.join(', ')}`);
    const invalid = Array.isArray(evidence.invalid_target_attributes) ? evidence.invalid_target_attributes : [];
    if (invalid.length > 0) reasons.push(`Invalid Books target attribute(s): ${invalid.join(', ')}`);
    if (evidence.tax_classification_conflict) reasons.push('BIR classification and explicit ATC code disagree');
    const duplicateCount = Number(evidence.duplicate_source_subject_count ?? 0);
    if (duplicateCount > 0) reasons.push(`${duplicateCount} duplicate source subject key(s) require review`);
    if (evidence.collision_candidates_truncated)
        reasons.push('Collision candidate list is truncated; review bounded evidence');
    return [...new Set(reasons)];
}

export function collisionCandidates(mapping: MigrationMapping): MigrationCollisionCandidate[] {
    const rows = mapping.evidence_metadata?.collision_candidates;
    return Array.isArray(rows) ? rows : [];
}

export function collisionSummaryText(candidate: MigrationCollisionCandidate): string {
    if (typeof candidate.summary === 'string' && candidate.summary.trim()) return candidate.summary;
    const entries = scalarEntries(candidate.summary);
    return (
        entries
            .slice(0, 4)
            .map(([key, value]) => `${key}: ${value}`)
            .join(' · ') || candidate.id
    );
}

function legacyExactUniqueKeyConflict(mapping: MigrationMapping, candidate: MigrationCollisionCandidate): boolean {
    if (!candidate.strong_key) return false;
    const attrs = mapping.source_display_metadata?.proposed_target_attributes ?? {};
    const parts = collisionSummaryText(candidate)
        .split(' · ')
        .map((part) => part.trim());
    const raw = (key: string) => (typeof attrs[key] === 'string' ? attrs[key] : null);
    switch (mapping.subject_type) {
        case 'account':
            return raw('account_number') !== null && parts[0] === raw('account_number');
        case 'tax_code':
            return raw('code') !== null && parts[0] === raw('code');
        case 'dimension':
            return (
                raw('dimension_type') !== null &&
                raw('code') !== null &&
                parts[0] === raw('dimension_type') &&
                parts[1] === raw('code')
            );
        default:
            return false;
    }
}

export function exactUniqueKeyConflict(mapping: MigrationMapping, candidate: MigrationCollisionCandidate): boolean {
    if (typeof candidate.exact_unique_key_conflict === 'boolean') return candidate.exact_unique_key_conflict;
    return legacyExactUniqueKeyConflict(mapping, candidate);
}

export function canonicalUniqueKeySimilarityWarning(mapping: MigrationMapping): string | null {
    if (!['account', 'tax_code', 'dimension'].includes(mapping.subject_type)) return null;
    const candidates = collisionCandidates(mapping);
    if (candidates.some((candidate) => exactUniqueKeyConflict(mapping, candidate))) return null;
    if (!candidates.some((candidate) => candidate.strong_key)) return null;
    return 'Strong canonical similarity exists: a candidate matches after normalization, but the exact raw unique key does not conflict with Books uniqueness. Creation remains available only as an explicit choice.';
}

export interface CreateApplicabilityBlock {
    blocked: boolean;
    reason?: string;
}

export function createApplicabilityBlock(mapping: MigrationMapping): CreateApplicabilityBlock {
    if (mapping.evidence_metadata?.collision_candidates_truncated === true) {
        return {
            blocked: true,
            reason: 'Creation is blocked because collision evidence is truncated; the UI cannot prove the target-copied unique key is appliable.',
        };
    }
    const candidates = collisionCandidates(mapping);
    const matches = (field: string) => candidates.some((candidate) => candidate.matched_fields.includes(field));
    switch (mapping.subject_type) {
        case 'account':
        case 'tax_code':
        case 'dimension':
            if (candidates.some((candidate) => exactUniqueKeyConflict(mapping, candidate))) {
                return {
                    blocked: true,
                    reason: 'Creation is blocked because the exact target-copied unique key already exists in Books reference data, including inactive rows where database uniqueness applies; choose reuse, quarantine, or rejection explicitly.',
                };
            }
            return { blocked: false };
        case 'financial_account':
            if (matches('ledger_account_key')) {
                return {
                    blocked: true,
                    reason: 'Creation is blocked because the target-copied ledger account key already exists in Books reference data, including inactive rows where database uniqueness applies; choose reuse, quarantine, or rejection explicitly.',
                };
            }
            return { blocked: false };
        case 'party':
            if (
                candidates.some(
                    (candidate) =>
                        candidate.active &&
                        (candidate.matched_fields.includes('name') || candidate.matched_fields.includes('tax_id')),
                )
            ) {
                return {
                    blocked: true,
                    reason: 'Creation is blocked because an active canonical party duplicate exists by name or tax ID; choose reuse, quarantine, or rejection explicitly.',
                };
            }
            return { blocked: false };
        default:
            return { blocked: false };
    }
}

export function signoffOptions(mapping: MigrationMapping, workspaceRole?: string | null): SignoffOption[] {
    const collisions = collisionCandidates(mapping).filter((candidate) => candidate.active);
    const missing = Array.isArray(mapping.evidence_metadata?.missing_required_fields)
        ? mapping.evidence_metadata.missing_required_fields
        : [];
    const invalid = Array.isArray(mapping.evidence_metadata?.invalid_target_attributes)
        ? mapping.evidence_metadata.invalid_target_attributes
        : [];
    const absent =
        mapping.dependency_input_json?.presence_state && mapping.dependency_input_json.presence_state !== 'present';
    const applicabilityBlock = createApplicabilityBlock(mapping);
    const createBlocked = absent || missing.length > 0 || invalid.length > 0 || applicabilityBlock.blocked;
    const privilegedRequired = mapping.subject_type === 'tax_code' || mapping.subject_type === 'currency';
    const roleBlocked = privilegedRequired && workspaceRole === 'admin';
    const authorityReason = roleBlocked
        ? 'Tax/BIR and currency signoff requires owner or accountant, not admin.'
        : undefined;

    return [
        {
            value: 'create_new',
            label:
                mapping.subject_type === 'currency'
                    ? 'Approve explicit currency policy evidence'
                    : 'Approve creation of a new target later',
            description:
                mapping.subject_type === 'currency'
                    ? 'Records explicit rate, amount-basis, and rounding evidence. No ledger or reference-data write happens now.'
                    : 'Records immutable approval for a later reference-data application lane. No target is created now.',
            enabled: !createBlocked && !roleBlocked,
            disabledReason: absent
                ? 'Source object is removed, deleted, or absent; creation is not allowed.'
                : missing.length > 0
                  ? `Creation is blocked because required source field(s) are missing: ${missing.join(', ')}.`
                  : invalid.length > 0
                    ? `Creation is blocked because target-copied attribute(s) are invalid: ${invalid.join(', ')}.`
                    : applicabilityBlock.blocked
                      ? applicabilityBlock.reason
                      : authorityReason,
            warningReason: canonicalUniqueKeySimilarityWarning(mapping) ?? undefined,
        },
        {
            value: 'reuse_existing',
            label: 'Approve reuse of an existing Books target',
            description:
                'Records immutable approval to reuse one selected active collision candidate in a later application lane. Nothing is linked now.',
            enabled: mapping.subject_type !== 'currency' && collisions.length > 0 && !roleBlocked && !absent,
            disabledReason:
                mapping.subject_type === 'currency'
                    ? 'Currency policy mappings cannot reuse typed reference-data targets.'
                    : collisions.length === 0
                      ? 'No active collision candidate is available in the bounded proposal evidence.'
                      : absent
                        ? 'Source object is removed, deleted, or absent; reuse is not allowed.'
                        : authorityReason,
        },
        {
            value: 'quarantine',
            label: 'Quarantine this source mapping',
            description:
                'Records an explicit decision that the source object must not be applied. This is visible exception evidence, not deletion or suppression.',
            enabled: !roleBlocked,
            disabledReason: authorityReason,
        },
        {
            value: 'reject',
            label: 'Reject this mapping proposal',
            description:
                'Records that the proposal is rejected as a whole. It does not edit source rows and does not create or reuse target data.',
            enabled: !roleBlocked,
            disabledReason: authorityReason,
        },
    ];
}

export function requiresBirEvidence(mapping: MigrationMapping, decisionType: MigrationDecisionType): boolean {
    return mapping.subject_type === 'tax_code' && (decisionType === 'create_new' || decisionType === 'reuse_existing');
}

export function requiresCurrencyEvidence(mapping: MigrationMapping, decisionType: MigrationDecisionType): boolean {
    return (
        mapping.subject_type === 'currency' &&
        decisionType === 'create_new' &&
        mapping.evidence_metadata?.currency_policy?.requires_explicit_rate_and_rounding_evidence === true
    );
}

export function terminalDecisionType(mapping: MigrationMapping): MigrationDecisionType | null {
    if (mapping.status !== 'approved' && mapping.status !== 'rejected') return null;
    const decisions = mapping.decisions ?? [];
    for (let index = decisions.length - 1; index >= 0; index -= 1) {
        const decisionType = decisions[index]?.decision_type;
        if (
            decisionType === 'create_new' ||
            decisionType === 'reuse_existing' ||
            decisionType === 'quarantine' ||
            decisionType === 'reject'
        ) {
            return decisionType;
        }
    }
    if (
        mapping.decision_action === 'create_new' ||
        mapping.decision_action === 'reuse_existing' ||
        mapping.decision_action === 'quarantine'
    ) {
        return mapping.decision_action;
    }
    return mapping.status === 'rejected' ? 'reject' : null;
}

export function terminalDecisionSummary(mapping: MigrationMapping): string | null {
    switch (terminalDecisionType(mapping)) {
        case 'create_new':
            return 'Terminal signoff: creation approved for a later reference-data lane; nothing was created now.';
        case 'reuse_existing':
            return 'Terminal signoff: reuse approved for a later reference-data lane; nothing was linked now.';
        case 'quarantine':
            return 'Terminal signoff: quarantined and excluded from later application; no ledger or reference-data write occurred.';
        case 'reject':
            return 'Terminal signoff: proposal rejected; no application or ledger write occurred.';
        default:
            return null;
    }
}

export function terminalDecisionBadgeLabel(mapping: MigrationMapping): string | null {
    switch (terminalDecisionType(mapping)) {
        case 'create_new':
            return 'Create approved for later lane';
        case 'reuse_existing':
            return 'Reuse approved for later lane';
        case 'quarantine':
            return 'Quarantined';
        case 'reject':
            return 'Rejected';
        default:
            return null;
    }
}

export function mappingCounts(mappings: MigrationMapping[]): Record<string, number> {
    return mappings.reduce<Record<string, number>>((counts, mapping) => {
        counts[mapping.status] = (counts[mapping.status] ?? 0) + 1;
        return counts;
    }, {});
}

export function scalarEntries(value: unknown, prefix = ''): Array<[string, string]> {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return [];
    return Object.entries(value as Record<string, unknown>).flatMap(([key, item]) => {
        const label = prefix ? `${prefix}.${key}` : key;
        if (item && typeof item === 'object' && !Array.isArray(item)) {
            return scalarEntries(item, label);
        }
        if (Array.isArray(item)) return [[label, JSON.stringify(item)]];
        if (item === null || ['string', 'number', 'boolean'].includes(typeof item)) {
            return [[label, item === null ? '—' : typeof item === 'string' ? item : JSON.stringify(item)]];
        }
        return [];
    });
}

export interface DecisionPreviewInput {
    resolutionReason?: string | null;
    decisionEvidence?: Record<string, unknown> | null;
    reuseTargetSnapshot?: unknown;
}

export function decisionPreview(
    mapping: MigrationMapping,
    decisionType: MigrationDecisionType,
    _reuseTargetId: string | null,
    input: DecisionPreviewInput = {},
): Record<string, unknown> {
    const diff: Record<string, unknown> =
        decisionType === 'create_new'
            ? {
                  action: 'create_new',
                  source_attributes: mapping.source_display_metadata?.proposed_target_attributes ?? {},
              }
            : decisionType === 'reuse_existing'
              ? {
                    action: 'reuse_existing',
                    source_attributes: mapping.source_display_metadata?.proposed_target_attributes ?? {},
                    target: input.reuseTargetSnapshot ?? null,
                }
              : {
                    action: decisionType,
                    reason: input.resolutionReason ?? null,
                };
    diff.decision_evidence = input.decisionEvidence ?? null;
    return diff;
}

export const migrationStatusLabel = mappingStatusLabel;
