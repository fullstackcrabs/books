import type { IngestionEnvelope, IngestionEvent, IngestionItem, JsonValue } from '@/types/books';

export type BankImportRowOutcome = 'created' | 'already_imported' | 'duplicate' | 'conflict' | 'failed';

export interface StagedBankImportCommitRowResult {
    item_id: string;
    row: number;
    outcome: BankImportRowOutcome;
    replayed: boolean;
    journal_id?: string;
    journal_status?: string;
    entry_number?: string;
    error?: string;
}

export interface StagedBankImportCommitResult {
    envelope_id: string;
    total: number;
    created: number;
    already_imported: number;
    duplicates: number;
    conflicts: number;
    failed: number;
    replayed: number;
    results: StagedBankImportCommitRowResult[];
}

export interface StagedBankImportCommitResponse {
    commit: StagedBankImportCommitResult;
}

export interface BankImportReferenceDetails {
    code?: string;
    message?: string;
    correction?: string;
    existing_journal_id?: string;
    existing_entry_number?: string;
    existing_status?: string;
    mismatched_fields?: string[];
}

export interface BankCommitOutcomeEvidence {
    outcome?: BankImportRowOutcome;
    replayed?: boolean;
    journalId?: string | null;
    journalStatus?: string | null;
    entryNumber?: string | null;
    error?: string | null;
    duplicate?: BankImportReferenceDetails | null;
    conflict?: BankImportReferenceDetails | null;
    warnings: string[];
}

export function outcomeHasJournalLinkage(outcome: BankImportRowOutcome | undefined): boolean {
    return outcome === 'created' || outcome === 'already_imported' || outcome === 'duplicate';
}

export type BankCommitAction = 'commit' | 'retry' | null;

export interface BankCommitEligibility {
    action: BankCommitAction;
    reason: string | null;
}

function record(value: JsonValue | null | undefined): Record<string, JsonValue> | null {
    return value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, JsonValue>) : null;
}

function stringValue(value: JsonValue | undefined): string | undefined {
    return typeof value === 'string' && value.trim() ? value : undefined;
}

function referenceDetails(value: JsonValue | undefined): BankImportReferenceDetails | null {
    const object = record(value);
    if (!object) return null;
    const mismatched = Array.isArray(object.mismatched_fields)
        ? object.mismatched_fields.filter((field): field is string => typeof field === 'string')
        : undefined;
    return {
        code: stringValue(object.code),
        message: stringValue(object.message),
        correction: stringValue(object.correction),
        existing_journal_id: stringValue(object.existing_journal_id),
        existing_entry_number: stringValue(object.existing_entry_number),
        existing_status: stringValue(object.existing_status),
        mismatched_fields: mismatched,
    };
}

function outcomeValue(value: JsonValue | undefined): BankImportRowOutcome | undefined {
    return value === 'created' ||
        value === 'already_imported' ||
        value === 'duplicate' ||
        value === 'conflict' ||
        value === 'failed'
        ? value
        : undefined;
}

export function latestBankCommitOutcomeEvidence(events: IngestionEvent[]): BankCommitOutcomeEvidence | null {
    for (let index = events.length - 1; index >= 0; index -= 1) {
        const event = events[index];
        if (event.event_type !== 'item.bank_import_commit_outcome') continue;
        const metadata = record(event.metadata);
        const serviceResult = record(metadata?.service_result) ?? metadata;
        if (!serviceResult) return null;
        const warnings = Array.isArray(serviceResult.warnings)
            ? serviceResult.warnings.filter(
                  (warning): warning is string => typeof warning === 'string' && Boolean(warning),
              )
            : [];
        return {
            outcome: outcomeValue(serviceResult.outcome),
            replayed: serviceResult.replayed === true,
            journalId: typeof serviceResult.journal_id === 'string' ? serviceResult.journal_id : null,
            journalStatus: typeof serviceResult.journal_status === 'string' ? serviceResult.journal_status : null,
            entryNumber: typeof serviceResult.entry_number === 'string' ? serviceResult.entry_number : null,
            error: typeof serviceResult.error === 'string' ? serviceResult.error : null,
            duplicate: referenceDetails(serviceResult.duplicate),
            conflict: referenceDetails(serviceResult.conflict),
            warnings,
        };
    }
    return null;
}

export function bankCommitEligibility({
    item,
    envelope,
    canDraft,
    bridgePermitted,
}: {
    item: Pick<IngestionItem, 'ingestion_state' | 'review_state' | 'commit_state'>;
    envelope: Pick<IngestionEnvelope, 'target_kind' | 'ingestion_state' | 'financial_account_id'> | null;
    canDraft: boolean;
    bridgePermitted: boolean;
}): BankCommitEligibility {
    if (!envelope)
        return { action: null, reason: 'Upload detail is unavailable, so commit eligibility cannot be evaluated.' };
    if (envelope.target_kind !== 'ledger_transaction_candidate') {
        return { action: null, reason: 'This row is not a ledger transaction candidate.' };
    }
    if (envelope.ingestion_state !== 'normalized' || item.ingestion_state !== 'normalized') {
        return { action: null, reason: 'Only normalized uploads and rows can be committed.' };
    }
    if (item.review_state === 'rejected' || item.commit_state === 'commit_not_applicable') {
        return { action: null, reason: 'Rejected or not-applicable rows cannot be committed.' };
    }
    if (!envelope.financial_account_id) {
        return { action: null, reason: 'Assign a financial account to the upload before committing.' };
    }
    if (!bridgePermitted) {
        return {
            action: null,
            reason: 'The staged bank-import commit bridge is disabled in the current ingestion compatibility mode.',
        };
    }
    if (!canDraft) {
        return { action: null, reason: 'Your current workspace role cannot draft journals.' };
    }
    if (!['ready', 'staging_effect_applied'].includes(item.review_state)) {
        return { action: null, reason: 'The row is not an approved staged row.' };
    }
    if (item.commit_state === 'ready_to_commit') return { action: 'commit', reason: null };
    if (item.commit_state === 'commit_failed') return { action: 'retry', reason: null };
    if (item.commit_state === 'commit_in_progress') {
        return { action: null, reason: 'A commit transaction already owns this row.' };
    }
    if (item.commit_state === 'journal_draft_committed' || item.commit_state === 'journal_post_committed') {
        return { action: null, reason: 'This row already has journal commit linkage.' };
    }
    return { action: null, reason: 'This row is not currently ready to commit.' };
}
