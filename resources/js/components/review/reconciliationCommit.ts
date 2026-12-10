import type { IngestionEnvelope, IngestionEvent, IngestionItem, JsonValue } from '@/types/books';

export type ReconciliationCommitRowOutcome = 'inserted' | 'existing' | 'failed';

export interface StagedReconciliationCommitRowResult {
    item_id: string;
    row: number;
    outcome: ReconciliationCommitRowOutcome;
    replayed: boolean;
    statement_line_id?: string;
    reconciliation_id?: string;
    external_id?: string;
    error?: string;
}

export interface StagedReconciliationCommitResult {
    envelope_id: string;
    reconciliation_id: string;
    total: number;
    inserted: number;
    existing: number;
    failed: number;
    replayed: number;
    results: StagedReconciliationCommitRowResult[];
}

export interface StagedReconciliationCommitResponse {
    commit: StagedReconciliationCommitResult;
}

export interface ReconciliationCommitOutcomeEvidence {
    outcome?: ReconciliationCommitRowOutcome;
    replayed?: boolean;
    statementLineId?: string | null;
    reconciliationId?: string | null;
    externalId?: string | null;
    error?: string | null;
}

export type ReconciliationCommitAction = 'commit' | 'retry' | null;

export interface ReconciliationCommitEligibility {
    action: ReconciliationCommitAction;
    reason: string | null;
}

function record(value: JsonValue | null | undefined): Record<string, JsonValue> | null {
    return value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, JsonValue>) : null;
}

function outcomeValue(value: JsonValue | undefined): ReconciliationCommitRowOutcome | undefined {
    return value === 'inserted' || value === 'existing' || value === 'failed' ? value : undefined;
}

export function outcomeHasStatementLinkage(outcome: ReconciliationCommitRowOutcome | undefined): boolean {
    return outcome === 'inserted' || outcome === 'existing';
}

export function latestReconciliationCommitOutcomeEvidence(
    events: IngestionEvent[],
): ReconciliationCommitOutcomeEvidence | null {
    for (let index = events.length - 1; index >= 0; index -= 1) {
        const event = events[index];
        if (event.event_type !== 'item.reconciliation_commit_outcome') continue;
        const metadata = record(event.metadata);
        if (!metadata) return null;
        return {
            outcome: outcomeValue(metadata.outcome),
            replayed: metadata.replayed === true,
            statementLineId: typeof metadata.statement_line_id === 'string' ? metadata.statement_line_id : null,
            reconciliationId: typeof metadata.reconciliation_id === 'string' ? metadata.reconciliation_id : null,
            externalId: typeof metadata.external_id === 'string' ? metadata.external_id : null,
            error: typeof metadata.error === 'string' ? metadata.error : null,
        };
    }
    return null;
}

export function reconciliationCommitEligibility({
    item,
    envelope,
    canReconcile,
    bridgePermitted,
}: {
    item: Pick<IngestionItem, 'ingestion_state' | 'review_state' | 'commit_state' | 'extraction_id'>;
    envelope: Pick<
        IngestionEnvelope,
        'target_kind' | 'ingestion_state' | 'financial_account_id' | 'source_extraction_id'
    > | null;
    canReconcile: boolean;
    bridgePermitted: boolean;
}): ReconciliationCommitEligibility {
    if (!envelope) {
        return { action: null, reason: 'Upload detail is unavailable, so commit eligibility cannot be evaluated.' };
    }
    if (envelope.target_kind !== 'reconciliation_statement_candidate') {
        return { action: null, reason: 'This row is not a reconciliation statement candidate.' };
    }
    if (envelope.ingestion_state !== 'normalized' || item.ingestion_state !== 'normalized') {
        return { action: null, reason: 'Only normalized extraction uploads and rows can be committed.' };
    }
    if (item.review_state === 'rejected' || item.commit_state === 'commit_not_applicable') {
        return { action: null, reason: 'Rejected or not-applicable rows cannot be committed.' };
    }
    if (!envelope.financial_account_id) {
        return { action: null, reason: 'Assign a financial account to the upload before committing.' };
    }
    if (!envelope.source_extraction_id || !item.extraction_id) {
        return { action: null, reason: 'Extraction provenance is unavailable, so this row cannot be committed.' };
    }
    if (envelope.source_extraction_id !== item.extraction_id) {
        return { action: null, reason: 'Row extraction provenance does not match the live upload provenance.' };
    }
    if (!bridgePermitted) {
        return {
            action: null,
            reason: 'The staged reconciliation commit bridge is disabled in the current ingestion compatibility mode.',
        };
    }
    if (!canReconcile) {
        return { action: null, reason: 'Your current workspace role cannot reconcile this account.' };
    }
    if (!['ready', 'staging_effect_applied'].includes(item.review_state)) {
        return { action: null, reason: 'The row is not an approved staged row.' };
    }
    if (item.commit_state === 'ready_to_commit') return { action: 'commit', reason: null };
    if (item.commit_state === 'commit_failed') return { action: 'retry', reason: null };
    if (item.commit_state === 'commit_in_progress') {
        return { action: null, reason: 'A commit transaction already owns this row.' };
    }
    if (item.commit_state === 'statement_line_committed') {
        return { action: null, reason: 'This row already has terminal statement-line linkage.' };
    }
    return { action: null, reason: 'This row is not currently ready to commit.' };
}

export type ReconciliationFailureKind = 'external_conflict' | 'period_locked' | 'outside_period' | 'other';

export function reconciliationFailureKind(error: string | null | undefined): ReconciliationFailureKind {
    if (!error) return 'other';
    if (error.includes('statement_line_external_id_conflict')) return 'external_conflict';
    if (error.includes('Period locked')) return 'period_locked';
    if (error.includes('outside the reconciliation statement period')) return 'outside_period';
    return 'other';
}
