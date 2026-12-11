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
        proposed_target_attributes: { name: 'Cash on Hand', account_number: 'x100' },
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

const collision = {
    id: 'target-1',
    active: true,
    exact: false,
    strong_key: true,
    matched_fields: ['account_number'],
    summary: 'X100 · existing target',
};

describe('PR109 round-2 independent reviewer probes', () => {
    it('keeps creation blocked for exact raw unique-key collisions including inactive rows', () => {
        const colliding = {
            ...baseMapping,
            source_display_metadata: {
                proposed_target_attributes: { name: 'Cash on Hand', account_number: 'X100' },
            },
            evidence_metadata: {
                collision_candidates: [{ ...collision, active: false, exact_unique_key_conflict: true }],
            },
        };
        expect(signoffOptions(colliding, 'owner').find((option) => option.value === 'create_new')?.enabled).toBe(false);
    });

    it('does not falsely claim a backend-unique account key exists when only canonical collision matching differs by case', () => {
        const colliding = {
            ...baseMapping,
            evidence_metadata: { collision_candidates: [{ ...collision, exact_unique_key_conflict: false }] },
        };
        const create = signoffOptions(colliding, 'owner').find((option) => option.value === 'create_new');
        expect(create?.enabled).toBe(true);
    });

    it('blocks party creation for active canonical name-only duplicates', () => {
        const party = {
            ...baseMapping,
            subject_type: 'party',
            evidence_metadata: {
                collision_candidates: [
                    {
                        ...collision,
                        strong_key: false,
                        matched_fields: ['name'],
                        summary: 'customer · Example Customer',
                    },
                ],
            },
        } as MigrationMapping;
        expect(signoffOptions(party, 'owner').find((option) => option.value === 'create_new')?.enabled).toBe(false);
    });

    it('uses backend-shaped decision evidence including explicit nulls', () => {
        expect(decisionPreview(baseMapping, 'create_new', null)).toEqual({
            action: 'create_new',
            source_attributes: { name: 'Cash on Hand', account_number: 'x100' },
            decision_evidence: null,
        });
        expect(decisionPreview(baseMapping, 'quarantine', null, { resolutionReason: 'bad source row' })).toEqual({
            action: 'quarantine',
            reason: 'bad source row',
            decision_evidence: null,
        });
    });
});
