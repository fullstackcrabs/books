import { describe, expect, it } from 'vitest';
import {
    aggregationStatusCopy,
    assignmentTags,
    assignmentValueForFamily,
    correctionEligibility,
    correctionOutcomeMessages,
    feedbackValueLabel,
    negativeFeedbackEligibility,
    proposalEffectValue,
    proposalEffectValueLabel,
    rejectedFeedbackValueLabel,
} from './ruleFeedback';

const base = {
    item: { ingestion_state: 'normalized', review_state: 'ready', commit_state: 'ready_to_commit' },
    envelope: { target_kind: 'ledger_transaction_candidate' },
    detailLoaded: true,
    canDraft: true,
} as const;

describe('correctionEligibility', () => {
    it('allows only normalized mutable ledger rows after assignment detail loads', () => {
        expect(correctionEligibility(base).correctable).toBe(true);
        expect(correctionEligibility({ ...base, detailLoaded: false }).reason).toContain('loading');
        expect(
            correctionEligibility({ ...base, envelope: { target_kind: 'reconciliation_statement_candidate' } }).reason,
        ).toContain('ledger transaction candidates');
    });

    it('freezes committed, rejected, quarantined, and read-only rows', () => {
        for (const input of [
            { ...base, item: { ...base.item, commit_state: 'journal_post_committed' } },
            { ...base, item: { ...base.item, commit_state: 'commit_in_progress' } },
            { ...base, item: { ...base.item, review_state: 'rejected' } },
            { ...base, item: { ...base.item, ingestion_state: 'quarantined' } },
            { ...base, canDraft: false },
        ]) {
            expect(correctionEligibility(input).correctable).toBe(false);
        }
    });
});

describe('assignment and proposal feedback values', () => {
    const assignment = {
        assigned_account_id: 'account-1',
        assigned_party_id: 'party-1',
        tags: ['one', 'two'],
    };

    it('uses exact staging assignment rather than guessing current values', () => {
        expect(assignmentValueForFamily(assignment as never, 'assign_category')).toEqual({
            kind: 'account',
            id: 'account-1',
        });
        expect(assignmentValueForFamily(assignment as never, 'assign_party')).toEqual({ kind: 'party', id: 'party-1' });
        expect(assignmentValueForFamily(assignment as never, 'add_tag')).toEqual({
            kind: 'tags',
            tags: ['one', 'two'],
        });
        expect(assignmentTags(null)).toEqual([]);
    });

    it('converts exact proposal effects for not-this payload construction', () => {
        expect(proposalEffectValue('assign_category', { target_account_id: 'account-2' })).toEqual({
            kind: 'account',
            id: 'account-2',
        });
        expect(proposalEffectValue('assign_party', { target_party_id: 'party-2' })).toEqual({
            kind: 'party',
            id: 'party-2',
        });
        expect(proposalEffectValue('add_tag', { tags: ['x'] })).toEqual({ kind: 'tags', tags: ['x'] });
        expect(proposalEffectValue('assign_category', {})).toBeNull();
    });

    it('labels values truthfully including empty exact tag sets', () => {
        expect(feedbackValueLabel({ kind: 'none' })).toBe('No assignment');
        expect(feedbackValueLabel({ kind: 'tags', tags: [] })).toBe('Exact tag set: no tags');
        expect(feedbackValueLabel({ kind: 'account', id: 'a' }, { account: () => 'Supplies' })).toBe(
            'Category: Supplies',
        );
    });

    it('labels proposed tag effects as additive rather than final exact sets', () => {
        expect(proposalEffectValueLabel('add_tag', { kind: 'tags', tags: ['x', 'y'] })).toBe(
            'Tags to add (additive): x, y',
        );
        expect(proposalEffectValueLabel('add_tag', { kind: 'tags', tags: [] })).toBe('Tags to add (additive): no tags');
        expect(proposalEffectValueLabel('assign_category', { kind: 'account', id: 'a' })).toBe('Category: a');
    });

    it('labels rejected tag evidence without claiming exact-set mutation semantics', () => {
        expect(rejectedFeedbackValueLabel({ kind: 'tags', tags: ['x'] })).toBe('Tags: x');
        expect(rejectedFeedbackValueLabel({ kind: 'none' })).toBe('No assignment');
    });
});

describe('outcome and aggregation copy', () => {
    it('labels idempotent replay without implying a duplicate correction', () => {
        expect(
            correctionOutcomeMessages({
                idempotent_replay: true,
                cancelled_proposal_ids: [],
                commit_state_reset: false,
                commit_readiness_restored: false,
            })[0],
        ).toContain('no duplicate correction');
    });

    it('distinguishes readiness restored from readiness still invalidated', () => {
        expect(
            correctionOutcomeMessages({
                idempotent_replay: false,
                cancelled_proposal_ids: [],
                commit_state_reset: true,
                commit_readiness_restored: true,
            })[0],
        ).toContain('revalidated back to ready');
        expect(
            correctionOutcomeMessages({
                idempotent_replay: false,
                cancelled_proposal_ids: [],
                commit_state_reset: true,
                commit_readiness_restored: false,
            })[0],
        ).toContain('not ready');
    });

    it('explains progress, conflicts, existing candidates, and negative evidence', () => {
        expect(
            aggregationStatusCopy({
                threshold: 2,
                positive_item_count: 1,
                negative_item_count: 1,
                disposition: 'insufficient_consensus',
            }).body,
        ).toContain('1/2');
        expect(
            aggregationStatusCopy({
                threshold: 2,
                positive_item_count: 2,
                negative_item_count: 0,
                disposition: 'conflicting_latest_values',
            }).tone,
        ).toBe('warning');
        expect(
            aggregationStatusCopy({
                threshold: 2,
                positive_item_count: 2,
                negative_item_count: 0,
                disposition: 'already_exists',
            }).title,
        ).toContain('already exists');
    });
});

describe('negativeFeedbackEligibility', () => {
    it('allows explicit negative evidence on frozen normalized rows while correction stays blocked', () => {
        const input = {
            ...base,
            item: { ...base.item, commit_state: 'journal_post_committed' },
        };
        expect(correctionEligibility(input).correctable).toBe(false);
        expect(negativeFeedbackEligibility(input)).toEqual({ allowed: true, reason: null });
    });

    it('still requires normalized ledger candidates and draft authority', () => {
        expect(
            negativeFeedbackEligibility({
                ...base,
                item: { ...base.item, ingestion_state: 'extracted' },
            }).allowed,
        ).toBe(false);
        expect(negativeFeedbackEligibility({ ...base, canDraft: false }).allowed).toBe(false);
    });
});
