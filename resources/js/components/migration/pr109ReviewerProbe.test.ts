import { describe, expect, it } from 'vitest';
import { decisionPreview, signoffOptions, type MigrationMapping } from './migrationMapping';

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

describe('PR109 reviewer probes', () => {
    it('blocks creation for inactive strong-key collisions because backend unique keys include inactive rows', () => {
        const colliding = {
            ...baseMapping,
            evidence_metadata: {
                collision_candidates: [
                    {
                        id: 'inactive-target',
                        active: false,
                        exact: false,
                        strong_key: true,
                        matched_fields: ['account_number'],
                        summary: '10100 · inactive target',
                    },
                ],
            },
        };
        const create = signoffOptions(colliding, 'owner').find((option) => option.value === 'create_new');
        expect(create?.enabled).toBe(false);
    });

    it('previews the exact backend target-diff shape rather than synthetic fields', () => {
        expect(decisionPreview(baseMapping, 'create_new', null)).toEqual({
            action: 'create_new',
            source_attributes: { name: 'Cash on Hand', account_number: '10100' },
            decision_evidence: null,
        });
        expect(decisionPreview(baseMapping, 'reject', null)).toEqual({
            action: 'reject',
            reason: null,
            decision_evidence: null,
        });
    });
});
