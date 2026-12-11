import { describe, expect, it } from 'vitest';
import {
    decisionPreview,
    mappingExceptionReasons,
    mappingProposalSummary,
    requiresBirEvidence,
    requiresCurrencyEvidence,
    signoffOptions,
    terminalDecisionBadgeLabel,
    terminalDecisionSummary,
    type MigrationMapping,
} from './migrationMapping';

const baseMapping = {
    state_id: 'state-1',
    mapping_id: 'mapping-1',
    root_batch_id: 'root-1',
    introduced_batch_id: 'batch-1',
    subject_object_identity_id: 'object-1',
    subject_type: 'account',
    subject_key: 'subject-1',
    source_display_metadata: {
        proposed_target_attributes: { name: 'Cash on Hand', account_number: '10100' },
    },
    dependency_input_json: { presence_state: 'present', name: 'cash on hand' },
    dependency_input_sha256: 'a'.repeat(64),
    decision_action: 'create_new',
    status: 'proposed',
    mapping_version: 1,
    evidence_metadata: { collision_candidates: [] },
    resolution_reason: null,
    proposed_target_type: 'account',
    proposed_target_id: null,
    confidence_basis_points: 7000,
} as MigrationMapping;

describe('migration mapping truthfulness helpers', () => {
    it('labels proposals as proposals rather than decisions', () => {
        expect(mappingProposalSummary(baseMapping)).toContain('Proposed');
        expect(
            mappingProposalSummary({ ...baseMapping, decision_action: 'reuse_existing', proposed_target_id: 'target' }),
        ).toContain('Proposed reuse');
    });

    it('blocks creation when source evidence cannot support it', () => {
        const invalid = {
            ...baseMapping,
            evidence_metadata: { collision_candidates: [], missing_required_fields: ['name'] },
        };
        const create = signoffOptions(invalid, 'owner').find((option) => option.value === 'create_new');
        expect(create?.enabled).toBe(false);
        expect(create?.disabledReason).toContain('missing');
    });

    it('blocks creation when an exact active strong-key collision requires explicit reuse review', () => {
        const colliding = {
            ...baseMapping,
            evidence_metadata: {
                collision_candidates: [
                    {
                        id: 'target-1',
                        active: true,
                        exact: true,
                        strong_key: true,
                        matched_fields: ['account_number'],
                        summary: {},
                    },
                ],
            },
        };
        const create = signoffOptions(colliding, 'owner').find((option) => option.value === 'create_new');
        expect(create?.enabled).toBe(false);
        expect(create?.disabledReason).toContain('strong-key collision');
    });

    it('requires owner or accountant for tax and currency signoff', () => {
        const tax = { ...baseMapping, subject_type: 'tax_code' };
        expect(signoffOptions(tax, 'admin').every((option) => !option.enabled)).toBe(true);
        expect(signoffOptions(tax, 'accountant').some((option) => option.enabled)).toBe(true);
    });

    it('requires explicit BIR and foreign-currency evidence only for approval paths', () => {
        const tax = { ...baseMapping, subject_type: 'tax_code' };
        expect(requiresBirEvidence(tax, 'create_new')).toBe(true);
        expect(requiresBirEvidence(tax, 'quarantine')).toBe(false);
        const currency = {
            ...baseMapping,
            subject_type: 'currency',
            evidence_metadata: { currency_policy: { requires_explicit_rate_and_rounding_evidence: true } },
        };
        expect(requiresCurrencyEvidence(currency, 'create_new')).toBe(true);
    });

    it('surfaces exact exception explanations without inventing resolution actions', () => {
        const mapping = {
            ...baseMapping,
            resolution_reason: 'existing Books reference-data collision requires explicit reuse/create review',
            evidence_metadata: {
                collision_candidates: [],
                invalid_target_attributes: ['account_type'],
                tax_classification_conflict: true,
            },
        };
        expect(mappingExceptionReasons(mapping).join(' ')).toContain('collision');
        expect(mappingExceptionReasons(mapping).join(' ')).toContain('account_type');
    });

    it('distinguishes terminal create, reuse, quarantine, and rejection evidence from open proposals', () => {
        expect(terminalDecisionSummary(baseMapping)).toBeNull();
        const quarantined = {
            ...baseMapping,
            status: 'rejected',
            decision_action: 'quarantine',
            decisions: [
                {
                    id: 'decision-1',
                    decision_sha256: 'b'.repeat(64),
                    decision_type: 'quarantine',
                    decision_target_type: null,
                    decision_target_id: null,
                    target_diff_json: null,
                    actor_capability: 'owner',
                    signed_off_by: 1,
                    signed_off_at: '2026-12-11T00:00:00Z',
                    accountant_note_sha256: null,
                },
            ],
        } as MigrationMapping;
        expect(terminalDecisionBadgeLabel(quarantined)).toBe('Quarantined');
        expect(terminalDecisionSummary(quarantined)).toContain('excluded from later application');
        expect(terminalDecisionSummary(quarantined)).not.toContain('nothing was created now');
        const rejected = {
            ...quarantined,
            decision_action: null,
            decisions: [{ ...quarantined.decisions![0], decision_type: 'reject' }],
        } as MigrationMapping;
        expect(terminalDecisionBadgeLabel(rejected)).toBe('Rejected');
        expect(terminalDecisionSummary(rejected)).toContain('proposal rejected');
    });

    it('previews exact after-state evidence for create, reuse, and non-application decisions', () => {
        expect(decisionPreview(baseMapping, 'create_new', null)).toMatchObject({
            action: 'create_new',
            applies_later: true,
        });
        expect(decisionPreview(baseMapping, 'reject', null)).toMatchObject({
            action: 'reject',
            applies_later: false,
        });
    });
});
