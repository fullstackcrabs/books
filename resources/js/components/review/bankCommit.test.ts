import { describe, expect, it } from 'vitest';
import { bankCommitEligibility, latestBankCommitOutcomeEvidence, outcomeHasJournalLinkage } from './bankCommit';
import type { IngestionEvent } from '@/types/books';

const eligibleInput = {
    item: { ingestion_state: 'normalized', review_state: 'ready', commit_state: 'ready_to_commit' },
    envelope: {
        target_kind: 'ledger_transaction_candidate',
        ingestion_state: 'normalized',
        financial_account_id: 'financial-account',
    },
    canDraft: true,
    bridgePermitted: true,
} as const;

describe('bankCommitEligibility', () => {
    it('allows explicit commit and retry only for truthful states', () => {
        expect(bankCommitEligibility(eligibleInput).action).toBe('commit');
        expect(
            bankCommitEligibility({
                ...eligibleInput,
                item: { ...eligibleInput.item, commit_state: 'commit_failed' },
            }).action,
        ).toBe('retry');
    });

    it('never offers commit for rejected, quarantined, or not-applicable rows', () => {
        for (const item of [
            { ...eligibleInput.item, review_state: 'rejected' },
            { ...eligibleInput.item, ingestion_state: 'quarantined' },
            { ...eligibleInput.item, commit_state: 'commit_not_applicable' },
        ]) {
            expect(bankCommitEligibility({ ...eligibleInput, item }).action).toBeNull();
        }
    });

    it('requires bridge availability, account scope, approval, and draft permission', () => {
        expect(bankCommitEligibility({ ...eligibleInput, bridgePermitted: false }).reason).toContain('disabled');
        expect(
            bankCommitEligibility({
                ...eligibleInput,
                envelope: { ...eligibleInput.envelope, financial_account_id: null },
            }).reason,
        ).toContain('financial account');
        expect(
            bankCommitEligibility({ ...eligibleInput, item: { ...eligibleInput.item, review_state: 'needs_review' } })
                .reason,
        ).toContain('approved');
        expect(bankCommitEligibility({ ...eligibleInput, canDraft: false }).reason).toContain('cannot draft');
    });
});

describe('latestBankCommitOutcomeEvidence', () => {
    it('extracts duplicate and conflict details from the newest commit outcome event', () => {
        const events = [
            {
                id: 'event-1',
                event_type: 'item.bank_import_commit_outcome',
                metadata: {
                    outcome: 'conflict',
                    service_result: {
                        outcome: 'conflict',
                        journal_id: null,
                        journal_status: null,
                        entry_number: null,
                        error: 'strong reference conflicts',
                        warnings: ['warning'],
                        conflict: {
                            code: 'strong_reference_conflict',
                            message: 'Reference already exists with different content',
                            correction: 'Open the journal before correcting this row.',
                            existing_journal_id: 'journal-1',
                            existing_entry_number: 'JE-001',
                            existing_status: 'posted',
                            mismatched_fields: ['amount'],
                        },
                    },
                },
            },
        ] as unknown as IngestionEvent[];

        expect(latestBankCommitOutcomeEvidence(events)).toMatchObject({
            outcome: 'conflict',
            error: 'strong reference conflicts',
            warnings: ['warning'],
            conflict: {
                existing_journal_id: 'journal-1',
                existing_entry_number: 'JE-001',
                mismatched_fields: ['amount'],
            },
        });
        expect(latestBankCommitOutcomeEvidence([])).toBeNull();
    });
});

describe('outcomeHasJournalLinkage', () => {
    it('treats only success-class outcomes as row journal linkage', () => {
        expect(outcomeHasJournalLinkage('created')).toBe(true);
        expect(outcomeHasJournalLinkage('already_imported')).toBe(true);
        expect(outcomeHasJournalLinkage('duplicate')).toBe(true);
        expect(outcomeHasJournalLinkage('conflict')).toBe(false);
        expect(outcomeHasJournalLinkage('failed')).toBe(false);
    });
});
