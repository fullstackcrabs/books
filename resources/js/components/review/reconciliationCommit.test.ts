import { describe, expect, it } from 'vitest';
import {
    latestReconciliationCommitOutcomeEvidence,
    outcomeHasStatementLinkage,
    reconciliationCommitEligibility,
    reconciliationFailureKind,
} from '@/components/review/reconciliationCommit';
import type { IngestionEvent } from '@/types/books';

const eligibleInput = {
    item: {
        ingestion_state: 'normalized',
        review_state: 'ready',
        commit_state: 'ready_to_commit',
        extraction_id: 'extraction-1',
    },
    envelope: {
        target_kind: 'reconciliation_statement_candidate',
        ingestion_state: 'normalized',
        financial_account_id: 'fa-1',
        source_extraction_id: 'extraction-1',
    },
    canReconcile: true,
    bridgePermitted: true,
} as const;

function outcomeEvent(metadata: Record<string, unknown>): IngestionEvent {
    return {
        id: 'event-1',
        workspace_id: 'ws',
        envelope_id: 'envelope',
        item_id: 'item',
        artifact_id: null,
        actor_type: 'user',
        actor_user_id: 1,
        axis: 'commit',
        event_type: 'item.reconciliation_commit_outcome',
        previous_state: null,
        next_state: null,
        reason: null,
        metadata: metadata as never,
        correlation_id: 'corr',
        created_at: '2026-12-10T00:00:00Z',
    };
}

describe('reconciliationCommitEligibility', () => {
    it('allows explicit commit and retry only for backend-authorized states', () => {
        expect(reconciliationCommitEligibility(eligibleInput)).toEqual({ action: 'commit', reason: null });
        expect(
            reconciliationCommitEligibility({
                ...eligibleInput,
                item: { ...eligibleInput.item, commit_state: 'commit_failed' },
            }),
        ).toEqual({ action: 'retry', reason: null });
    });

    it('never offers commit for terminal, in-progress, rejected, or not-applicable rows', () => {
        for (const commitState of ['statement_line_committed', 'commit_in_progress', 'commit_not_applicable']) {
            expect(
                reconciliationCommitEligibility({
                    ...eligibleInput,
                    item: { ...eligibleInput.item, commit_state: commitState },
                }).action,
            ).toBeNull();
        }
        expect(
            reconciliationCommitEligibility({
                ...eligibleInput,
                item: { ...eligibleInput.item, review_state: 'rejected' },
            }).action,
        ).toBeNull();
    });

    it('requires extraction provenance, account scope, approval, permission, and bridge availability', () => {
        const cases = [
            { ...eligibleInput, envelope: { ...eligibleInput.envelope, financial_account_id: null } },
            { ...eligibleInput, envelope: { ...eligibleInput.envelope, source_extraction_id: null } },
            { ...eligibleInput, envelope: { ...eligibleInput.envelope, source_extraction_id: 'other' } },
            { ...eligibleInput, item: { ...eligibleInput.item, extraction_id: null } },
            { ...eligibleInput, item: { ...eligibleInput.item, review_state: 'needs_review' } },
            { ...eligibleInput, canReconcile: false },
            { ...eligibleInput, bridgePermitted: false },
        ];
        for (const input of cases) expect(reconciliationCommitEligibility(input).action).toBeNull();
    });
});

describe('latestReconciliationCommitOutcomeEvidence', () => {
    it('extracts the latest truthful outcome metadata', () => {
        const evidence = latestReconciliationCommitOutcomeEvidence([
            outcomeEvent({ outcome: 'failed', replayed: false, error: 'old' }),
            outcomeEvent({
                outcome: 'existing',
                replayed: true,
                statement_line_id: 'line-1',
                reconciliation_id: 'recon-1',
                external_id: 'external-1',
                error: null,
            }),
        ]);
        expect(evidence).toMatchObject({
            outcome: 'existing',
            replayed: true,
            statementLineId: 'line-1',
            reconciliationId: 'recon-1',
            externalId: 'external-1',
        });
    });

    it('limits statement linkage to inserted or existing outcomes', () => {
        expect(outcomeHasStatementLinkage('inserted')).toBe(true);
        expect(outcomeHasStatementLinkage('existing')).toBe(true);
        expect(outcomeHasStatementLinkage('failed')).toBe(false);
        expect(outcomeHasStatementLinkage(undefined)).toBe(false);
    });
});

describe('reconciliationFailureKind', () => {
    it('classifies only stable backend failure text for handoff copy', () => {
        expect(reconciliationFailureKind('statement_line_external_id_conflict')).toBe('external_conflict');
        expect(reconciliationFailureKind('Period locked: date 2026-11-03')).toBe('period_locked');
        expect(
            reconciliationFailureKind('Extracted statement line date is outside the reconciliation statement period'),
        ).toBe('outside_period');
        expect(reconciliationFailureKind('other failure')).toBe('other');
        expect(reconciliationFailureKind(null)).toBe('other');
    });
});
