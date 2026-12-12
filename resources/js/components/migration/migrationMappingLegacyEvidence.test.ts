import { describe, expect, it } from 'vitest';
import { signoffOptions, type MigrationMapping } from './migrationMapping';

const baseMapping = {
    state_id: 'state-1',
    mapping_id: 'mapping-1',
    root_batch_id: 'root-1',
    introduced_batch_id: 'batch-1',
    subject_object_identity_id: 'object-1',
    subject_type: 'account',
    subject_key: 'subject-1',
    source_display_metadata: {
        proposed_target_attributes: { name: 'Cash on Hand', account_number: 'X · 100' },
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

describe('migration mapping legacy evidence', () => {
    it('does not enable create for an exact legacy unique-key collision whose key contains the summary delimiter', () => {
        const legacyCollisionMapping = {
            ...baseMapping,
            evidence_metadata: {
                collision_candidates: [
                    {
                        id: 'legacy-target',
                        active: false,
                        exact: false,
                        strong_key: true,
                        matched_fields: ['account_number'],
                        summary: 'X · 100 · Existing Target',
                    },
                ],
            },
        };
        expect(
            signoffOptions(legacyCollisionMapping, 'owner').find((option) => option.value === 'create_new')?.enabled,
        ).toBe(false);
    });
});
