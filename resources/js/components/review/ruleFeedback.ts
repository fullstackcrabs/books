import type {
    IngestionEnvelope,
    IngestionItem,
    IngestionItemStagingAssignment,
    JsonValue,
    RuleFeedbackActionFamily,
    RuleFeedbackValue,
} from '@/types/books';

export interface NegativeFeedbackEligibility {
    allowed: boolean;
    reason: string | null;
}

export function negativeFeedbackEligibility(input: CorrectionEligibilityInput): NegativeFeedbackEligibility {
    if (!input.detailLoaded) return { allowed: false, reason: 'Current assignment detail is still loading.' };
    if (!input.envelope || input.envelope.target_kind !== 'ledger_transaction_candidate') {
        return {
            allowed: false,
            reason: 'Not-this feedback supports only ledger transaction candidates. This row is outside that feedback surface.',
        };
    }
    if (input.item.ingestion_state !== 'normalized') {
        return {
            allowed: false,
            reason: `Not-this feedback requires a normalized row; this row is ${input.item.ingestion_state}.`,
        };
    }
    if (!input.canDraft) {
        return { allowed: false, reason: 'Your current workspace role can inspect feedback but cannot record it.' };
    }
    return { allowed: true, reason: null };
}

export interface CorrectionEligibilityInput {
    item: Pick<IngestionItem, 'ingestion_state' | 'review_state' | 'commit_state'>;
    envelope: Pick<IngestionEnvelope, 'target_kind'> | null | undefined;
    detailLoaded: boolean;
    canDraft: boolean;
}

export interface CorrectionEligibility {
    correctable: boolean;
    reason: string | null;
}

const FROZEN_COMMIT_STATES = new Set([
    'commit_in_progress',
    'journal_draft_committed',
    'journal_post_committed',
    'statement_line_committed',
    'commit_not_applicable',
]);

export function correctionEligibility(input: CorrectionEligibilityInput): CorrectionEligibility {
    if (!input.detailLoaded) return { correctable: false, reason: 'Current assignment detail is still loading.' };
    if (!input.envelope || input.envelope.target_kind !== 'ledger_transaction_candidate') {
        return {
            correctable: false,
            reason: 'Rule feedback v1 supports only ledger transaction candidates. This row is outside that correction surface.',
        };
    }
    if (input.item.ingestion_state !== 'normalized') {
        return {
            correctable: false,
            reason: `Row ingestion state is ${input.item.ingestion_state}; corrections require a normalized row.`,
        };
    }
    if (input.item.review_state === 'rejected') {
        return { correctable: false, reason: 'Rejected rows cannot be corrected without reopening the row.' };
    }
    if (FROZEN_COMMIT_STATES.has(input.item.commit_state)) {
        return {
            correctable: false,
            reason: `Commit state ${input.item.commit_state} is frozen; correction is unavailable rather than rewriting committed truth.`,
        };
    }
    if (!input.canDraft) {
        return {
            correctable: false,
            reason: 'Your current workspace role can inspect feedback but cannot draft corrections.',
        };
    }
    return { correctable: true, reason: null };
}

function noneValue(): RuleFeedbackValue {
    return { kind: 'none' };
}

export function assignmentValueForFamily(
    assignment: IngestionItemStagingAssignment | null | undefined,
    family: RuleFeedbackActionFamily,
): RuleFeedbackValue {
    if (family === 'assign_category') {
        return assignment?.assigned_account_id ? { kind: 'account', id: assignment.assigned_account_id } : noneValue();
    }
    if (family === 'assign_party') {
        return assignment?.assigned_party_id ? { kind: 'party', id: assignment.assigned_party_id } : noneValue();
    }
    return { kind: 'tags', tags: assignmentTags(assignment) };
}

export function assignmentTags(assignment: IngestionItemStagingAssignment | null | undefined): string[] {
    const tags = assignment?.tags;
    if (!Array.isArray(tags)) return [];
    return tags.filter((tag): tag is string => typeof tag === 'string');
}

function stringField(object: Record<string, JsonValue>, key: string): string | null {
    const value = object[key];
    return typeof value === 'string' && value.trim() ? value : null;
}

export function proposalEffectValue(
    family: RuleFeedbackActionFamily,
    effect: Record<string, JsonValue>,
): RuleFeedbackValue | null {
    if (family === 'assign_category') {
        const id = stringField(effect, 'target_account_id');
        return id ? { kind: 'account', id } : null;
    }
    if (family === 'assign_party') {
        const id = stringField(effect, 'target_party_id');
        return id ? { kind: 'party', id } : null;
    }
    const rawTags = effect.tags;
    if (!Array.isArray(rawTags)) return null;
    return { kind: 'tags', tags: rawTags.filter((tag): tag is string => typeof tag === 'string') };
}

export function feedbackValueLabel(
    value: RuleFeedbackValue | null | undefined,
    labels: { account?: (id: string) => string; party?: (id: string) => string } = {},
): string {
    if (!value) return 'Unavailable';
    const kind = typeof value.kind === 'string' ? value.kind : 'none';
    if (kind === 'none') return 'No assignment';
    if (kind === 'account') {
        const id = typeof value.id === 'string' ? value.id : '';
        return id ? `Category: ${labels.account?.(id) ?? id}` : 'Category unavailable';
    }
    if (kind === 'party') {
        const id = typeof value.id === 'string' ? value.id : '';
        return id ? `Party: ${labels.party?.(id) ?? id}` : 'Party unavailable';
    }
    if (kind === 'tags') {
        const tags = Array.isArray(value.tags)
            ? value.tags.filter((tag): tag is string => typeof tag === 'string')
            : [];
        return tags.length > 0 ? `Exact tag set: ${tags.join(', ')}` : 'Exact tag set: no tags';
    }
    return `Unsupported value kind ${kind}`;
}

export function rejectedFeedbackValueLabel(
    value: RuleFeedbackValue | null | undefined,
    labels: { account?: (id: string) => string; party?: (id: string) => string } = {},
): string {
    if (value?.kind === 'tags') {
        const tags = Array.isArray(value.tags)
            ? value.tags.filter((tag): tag is string => typeof tag === 'string')
            : [];
        return tags.length > 0 ? `Tags: ${tags.join(', ')}` : 'Tags: no tags';
    }
    return feedbackValueLabel(value, labels);
}

export function proposalEffectValueLabel(
    family: RuleFeedbackActionFamily,
    value: RuleFeedbackValue | null | undefined,
    labels: { account?: (id: string) => string; party?: (id: string) => string } = {},
): string {
    if (family === 'add_tag' && value?.kind === 'tags') {
        const tags = Array.isArray(value.tags)
            ? value.tags.filter((tag): tag is string => typeof tag === 'string')
            : [];
        return tags.length > 0 ? `Tags to add (additive): ${tags.join(', ')}` : 'Tags to add (additive): no tags';
    }
    return feedbackValueLabel(value, labels);
}

export function correctionOutcomeMessages(outcome: {
    idempotent_replay: boolean;
    cancelled_proposal_ids: string[];
    commit_state_reset: boolean;
    commit_readiness_restored: boolean;
}): string[] {
    const messages: string[] = [];
    if (outcome.idempotent_replay)
        messages.push('Stored idempotent outcome replayed; no duplicate correction was applied.');
    if (outcome.cancelled_proposal_ids.length > 0) {
        messages.push(
            `${outcome.cancelled_proposal_ids.length} overlapping unapproved ${outcome.cancelled_proposal_ids.length === 1 ? 'proposal was' : 'proposals were'} cancelled before applying this correction.`,
        );
    }
    if (outcome.commit_state_reset) {
        messages.push(
            outcome.commit_readiness_restored
                ? 'Commit readiness was invalidated and synchronously revalidated back to ready after the correction.'
                : 'Commit readiness was invalidated; the row is not ready until normal review re-approves it.',
        );
    }
    return messages;
}

export function aggregationStatusCopy(summary: {
    threshold: number;
    positive_item_count: number;
    negative_item_count: number;
    disposition: string;
    disposition_reason?: string | null;
}): { title: string; body: string; tone: 'success' | 'warning' | 'neutral' } {
    const progress = `${summary.positive_item_count}/${summary.threshold} distinct items have latest positive agreement`;
    const negatives =
        summary.negative_item_count > 0
            ? ` ${summary.negative_item_count} latest ${summary.negative_item_count === 1 ? 'item is' : 'items are'} negative audit evidence and contribute no positive support.`
            : '';
    if (summary.disposition === 'created') {
        return {
            title: 'Inert learned candidate created',
            body: `${progress}. The candidate is learned-only and cannot affect production until explicit human approval and enablement.${negatives}`,
            tone: 'success',
        };
    }
    if (summary.disposition === 'already_exists') {
        return {
            title: 'Learned candidate already exists',
            body: `${progress}. No duplicate candidate was created.${negatives}`,
            tone: 'success',
        };
    }
    if (summary.disposition === 'conflicting_latest_values') {
        return {
            title: 'Conflicting correction evidence',
            body:
                summary.disposition_reason ??
                `Latest positive corrections disagree across rows; no candidate was created.${negatives}`,
            tone: 'warning',
        };
    }
    if (summary.disposition === 'cleared_value') {
        return {
            title: 'No learned action for an explicit clear',
            body:
                summary.disposition_reason ??
                `Clearing a value is recorded as feedback but never becomes a no-op learned action.${negatives}`,
            tone: 'neutral',
        };
    }
    return {
        title: 'Consensus still insufficient',
        body: `${summary.disposition_reason ?? `${progress}; no candidate was created.`}${negatives}`,
        tone: 'neutral',
    };
}
