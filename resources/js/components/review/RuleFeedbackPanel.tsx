import { Link } from '@inertiajs/react';
import { AlertTriangle, CheckCircle2, Loader2, MessageSquarePlus, ShieldAlert, ThumbsDown } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { fetchWorkspaceJson, postWorkspaceJson } from '@/components/review/api';
import { FeedbackGroupSummary } from '@/components/review/FeedbackGroupSummary';
import { EmptyValue, ErrorPanel, Field, formatDateTime, shortHash, stateLabel } from '@/components/review/ingestionUi';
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
} from '@/components/review/ruleFeedback';
import { Combobox } from '@/components/ui/Combobox';
import {
    canDraftJournals,
    workspacePath,
    type AccountItem,
    type FinancialAccountOption,
    type IngestionEnvelope,
    type IngestionItem,
    type IngestionItemDetail,
    type ItemFeedbackResponse,
    type ManualCorrectionResponse,
    type NegativeFeedbackResponse,
    type PartyItem,
    type RuleFeedbackActionFamily,
    type RuleFeedbackEvent,
    type RuleFeedbackValue,
    type WorkspaceRole,
} from '@/types/books';

interface PartiesResponse {
    parties: PartyItem[];
}

const inputClass =
    'min-h-10 w-full rounded-md border border-slate-300 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/25 focus:outline-none disabled:cursor-not-allowed disabled:opacity-60 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100';
const primaryButton =
    'inline-flex min-h-10 max-w-full cursor-pointer items-center justify-center gap-2 rounded-md bg-[#2a9d8f] px-3 py-2 text-center text-sm font-bold whitespace-normal text-white hover:bg-[#23867a] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55';

const dangerButton =
    'inline-flex min-h-9 max-w-full cursor-pointer items-center justify-center gap-1.5 rounded-md border border-rose-300 px-2.5 py-1.5 text-center text-xs font-semibold whitespace-normal text-rose-700 hover:bg-rose-50 focus:ring-2 focus:ring-rose-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-rose-800 dark:text-rose-300 dark:hover:bg-rose-950/30';

function familyLabel(family: RuleFeedbackActionFamily): string {
    if (family === 'assign_category') return 'category';
    if (family === 'assign_party') return 'party';
    return 'exact tag set';
}

function payloadForValue(family: RuleFeedbackActionFamily, value: RuleFeedbackValue): Record<string, unknown> {
    if (family === 'assign_category') {
        return { target_account_id: value.kind === 'account' && typeof value.id === 'string' ? value.id : null };
    }
    if (family === 'assign_party') {
        return { target_party_id: value.kind === 'party' && typeof value.id === 'string' ? value.id : null };
    }
    return {
        tags: Array.isArray(value.tags) ? value.tags.filter((tag): tag is string => typeof tag === 'string') : [],
    };
}

function parseTagsInput(raw: string): string[] {
    return raw
        .split(',')
        .map((tag) => tag.trim())
        .filter(Boolean);
}

function valueIsExplicit(value: RuleFeedbackValue): boolean {
    if (value.kind === 'tags') return Array.isArray(value.tags);
    return value.kind !== 'none';
}

function FeedbackTimeline({
    events,
    labels,
    financialAccountName,
    selectedGroupKey,
    onSelectGroup,
}: {
    events: RuleFeedbackEvent[];
    labels: { account: (id: string) => string; party: (id: string) => string };
    financialAccountName: (id: string | null) => string;
    selectedGroupKey: string | null;
    onSelectGroup: (key: string) => void;
}) {
    if (events.length === 0) {
        return (
            <p className="rounded-lg border border-dashed border-slate-300 px-3 py-4 text-sm text-slate-500 dark:border-slate-700 dark:text-slate-400">
                No correction or negative feedback has been recorded for this row.
            </p>
        );
    }
    return (
        <ol className="space-y-2">
            {events.map((event) => (
                <li
                    key={event.id}
                    className="rounded-lg border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/45"
                >
                    <div className="flex flex-wrap items-center gap-2">
                        <span
                            className={`rounded-md border px-1.5 py-0.5 text-[10px] font-bold ${
                                event.polarity === 'negative'
                                    ? 'border-rose-200 bg-rose-50 text-rose-700 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-300'
                                    : 'border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-300'
                            }`}
                        >
                            {event.polarity}
                        </span>
                        <span className="text-xs font-bold text-slate-900 dark:text-slate-100">
                            {stateLabel(event.feedback_kind)} ·{' '}
                            {event.polarity === 'negative' && event.action_family === 'add_tag'
                                ? 'tag value'
                                : familyLabel(event.action_family)}
                        </span>
                        {event.created_at && (
                            <time className="text-[11px] text-slate-500 dark:text-slate-400">
                                {formatDateTime(event.created_at)}
                            </time>
                        )}
                    </div>
                    {event.polarity === 'negative' ? (
                        <div className="mt-2 grid gap-2 text-xs sm:grid-cols-2">
                            <p className="text-slate-600 dark:text-slate-300">
                                <span className="font-semibold">Rejected value:</span>{' '}
                                {rejectedFeedbackValueLabel(event.prior_value, labels)}
                            </p>
                            <p className="text-slate-600 dark:text-slate-300">
                                <span className="font-semibold">Result:</span>{' '}
                                {event.feedback_kind === 'proposal_rejection'
                                    ? 'the whole proposal was rejected; no row-level mutation or selective suppression occurred.'
                                    : 'negative evidence only; assignment and proposal remain unchanged.'}
                            </p>
                        </div>
                    ) : (
                        <div className="mt-2 grid gap-2 text-xs sm:grid-cols-2">
                            <p className="text-slate-600 dark:text-slate-300">
                                <span className="font-semibold">Before:</span>{' '}
                                {feedbackValueLabel(event.prior_value, labels)}
                            </p>
                            <p className="text-slate-600 dark:text-slate-300">
                                <span className="font-semibold">After:</span>{' '}
                                {feedbackValueLabel(event.new_value, labels)}
                            </p>
                        </div>
                    )}
                    <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                        Source {event.prior_source_type} · account scope{' '}
                        {financialAccountName(event.financial_account_id)} · actor {event.actor_type ?? 'user'}
                        {event.actor_user_id ? ` ${event.actor_user_id}` : ''} · sequence{' '}
                        {event.feedback_sequence ?? 'unavailable'}
                    </p>
                    {event.reason && (
                        <p className="mt-1 text-xs wrap-anywhere text-slate-600 dark:text-slate-300">
                            Reason: {event.reason}
                        </p>
                    )}
                    <button
                        type="button"
                        onClick={() => onSelectGroup(event.feedback_group_key)}
                        className={`mt-2 rounded-md px-2 py-1 font-mono text-[11px] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none ${
                            selectedGroupKey === event.feedback_group_key
                                ? 'bg-[#2a9d8f]/15 text-[#176458] dark:text-emerald-200'
                                : 'bg-slate-200/70 text-slate-600 hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700'
                        }`}
                        aria-label={`Show feedback consensus group ${event.feedback_group_key}`}
                    >
                        group {shortHash(event.feedback_group_key, 14)}
                    </button>
                </li>
            ))}
        </ol>
    );
}

export function RuleFeedbackPanel({
    slug,
    item,
    envelope,
    detail,
    detailLoading,
    accounts,
    financialAccounts,
    workspaceRole,
    onDetailReload,
    onQueueChanged,
}: {
    slug: string;
    item: IngestionItem;
    envelope: IngestionEnvelope | null;
    detail: IngestionItemDetail | null;
    detailLoading: boolean;
    accounts: AccountItem[] | null;
    financialAccounts: FinancialAccountOption[] | null;
    workspaceRole: WorkspaceRole | undefined;
    onDetailReload: () => Promise<void> | void;
    onQueueChanged: () => void;
}) {
    const detailForCurrent = detail?.item.id === item.id ? detail : null;
    const detailLoaded = Boolean(detailForCurrent);
    const freshestItem = detailForCurrent?.item ?? item;
    const assignment = detailForCurrent?.staging_assignment ?? null;
    const openEffects = detailForCurrent?.open_proposal_effects ?? [];
    const [parties, setParties] = useState<PartyItem[] | null>(null);
    const [partyError, setPartyError] = useState<string | null>(null);
    const [events, setEvents] = useState<RuleFeedbackEvent[]>([]);
    const [feedbackError, setFeedbackError] = useState<string | null>(null);
    const [feedbackLoading, setFeedbackLoading] = useState(false);
    const [categoryId, setCategoryId] = useState('');
    const [partyId, setPartyId] = useState('');
    const [tagsText, setTagsText] = useState('');
    const [reason, setReason] = useState('');
    const [pending, setPending] = useState<string | null>(null);
    const [actionError, setActionError] = useState<string | null>(null);
    const [outcome, setOutcome] = useState<ManualCorrectionResponse['outcome'] | null>(null);
    const [negativeOutcome, setNegativeOutcome] = useState<NegativeFeedbackResponse['outcome'] | null>(null);
    const [selectedGroupKey, setSelectedGroupKey] = useState<string | null>(null);
    const [groupRefreshNonce, setGroupRefreshNonce] = useState(0);
    const initializedRef = useRef<string | null>(null);
    const correctionKeysRef = useRef<Record<RuleFeedbackActionFamily, string>>({
        assign_category: crypto.randomUUID(),
        assign_party: crypto.randomUUID(),
        add_tag: crypto.randomUUID(),
    });
    const negativeKeysRef = useRef(new Map<string, string>());

    const loadFeedback = useCallback(async () => {
        if (!slug || !item.id) return;
        setFeedbackLoading(true);
        setFeedbackError(null);
        try {
            const response = await fetchWorkspaceJson<ItemFeedbackResponse>(
                slug,
                `/ingestion/items/${encodeURIComponent(item.id)}/feedback`,
            );
            setEvents(response.events);
            setSelectedGroupKey((current) => current ?? response.events.at(-1)?.feedback_group_key ?? null);
        } catch (error) {
            setFeedbackError(error instanceof Error ? error.message : String(error));
        } finally {
            setFeedbackLoading(false);
        }
    }, [slug, item.id]);

    useEffect(() => {
        void loadFeedback();
    }, [loadFeedback]);

    useEffect(() => {
        if (!slug) return;
        fetchWorkspaceJson<PartiesResponse>(slug, '/parties')
            .then((response) => setParties(response.parties))
            .catch((error) => {
                setParties([]);
                setPartyError(error instanceof Error ? error.message : String(error));
            });
    }, [slug]);

    useEffect(() => {
        if (!detailForCurrent || initializedRef.current === item.id) return;
        initializedRef.current = item.id;
        setCategoryId(assignment?.assigned_account_id ?? '');
        setPartyId(assignment?.assigned_party_id ?? '');
        setTagsText(assignmentTags(assignment).join(', '));
    }, [assignment, detailForCurrent, item.id]);

    useEffect(() => {
        initializedRef.current = null;
        setOutcome(null);
        setNegativeOutcome(null);
        setActionError(null);
        setReason('');
        setSelectedGroupKey(null);
        setGroupRefreshNonce(0);
        correctionKeysRef.current = {
            assign_category: crypto.randomUUID(),
            assign_party: crypto.randomUUID(),
            add_tag: crypto.randomUUID(),
        };
        negativeKeysRef.current.clear();
    }, [item.id]);

    const accountById = useMemo(() => new Map((accounts ?? []).map((account) => [account.id, account])), [accounts]);
    const partyById = useMemo(() => new Map((parties ?? []).map((party) => [party.id, party])), [parties]);
    const financialAccountById = useMemo(
        () => new Map((financialAccounts ?? []).map((account) => [account.id, account])),
        [financialAccounts],
    );
    const labels = useMemo(
        () => ({
            account: (id: string) => {
                const account = accountById.get(id);
                return account ? `${account.account_number ?? ''} ${account.name}`.trim() : id;
            },
            party: (id: string) => partyById.get(id)?.name ?? id,
        }),
        [accountById, partyById],
    );
    const financialAccountName = useCallback(
        (id: string | null) => {
            if (!id) return 'unassigned account scope';
            const account = financialAccountById.get(id);
            return account ? `${account.name} (${account.currency_code})` : id;
        },
        [financialAccountById],
    );

    const eligibility = correctionEligibility({
        item: freshestItem,
        envelope,
        detailLoaded,
        canDraft: canDraftJournals(workspaceRole),
    });
    const negativeEligibility = negativeFeedbackEligibility({
        item: freshestItem,
        envelope,
        detailLoaded,
        canDraft: canDraftJournals(workspaceRole),
    });
    const correctionDisabled = !eligibility.correctable || pending !== null;
    const notThisDisabled = !negativeEligibility.allowed || pending !== null;

    const accountOptions = useMemo(() => {
        const active = (accounts ?? [])
            .filter((account) => account.is_active !== false)
            .map((account) => ({
                value: account.id,
                label: `${account.account_number ?? 'No number'} · ${account.name} · ${stateLabel(account.account_type)}`,
            }));
        if (
            assignment?.assigned_account_id &&
            !active.some((option) => option.value === assignment.assigned_account_id)
        ) {
            active.unshift({
                value: assignment.assigned_account_id,
                label: `Current inactive/unavailable account ${assignment.assigned_account_id}`,
            });
        }
        return active;
    }, [accounts, assignment?.assigned_account_id]);
    const partyOptions = useMemo(() => {
        const active = (parties ?? [])
            .filter((party) => party.is_active)
            .map((party) => ({ value: party.id, label: `${party.name} · ${stateLabel(party.party_type)}` }));
        if (assignment?.assigned_party_id && !active.some((option) => option.value === assignment.assigned_party_id)) {
            active.unshift({
                value: assignment.assigned_party_id,
                label: `Current inactive/unavailable party ${assignment.assigned_party_id}`,
            });
        }
        return active;
    }, [parties, assignment?.assigned_party_id]);

    const reloadAfterMutation = useCallback(async () => {
        setGroupRefreshNonce((nonce) => nonce + 1);
        await Promise.all([loadFeedback(), Promise.resolve(onDetailReload())]);
        onQueueChanged();
    }, [loadFeedback, onDetailReload, onQueueChanged]);

    const submitCorrection = async (family: RuleFeedbackActionFamily) => {
        if (!eligibility.correctable || pending) return;
        const value: RuleFeedbackValue =
            family === 'assign_category'
                ? categoryId
                    ? { kind: 'account', id: categoryId }
                    : { kind: 'none' }
                : family === 'assign_party'
                  ? partyId
                      ? { kind: 'party', id: partyId }
                      : { kind: 'none' }
                  : { kind: 'tags', tags: parseTagsInput(tagsText) };
        setPending(`correct-${family}`);
        setActionError(null);
        setOutcome(null);
        setNegativeOutcome(null);
        try {
            const response = await postWorkspaceJson<ManualCorrectionResponse>(
                slug,
                `/ingestion/items/${encodeURIComponent(item.id)}/manual-correction`,
                {
                    action_family: family,
                    ...payloadForValue(family, value),
                    reason: reason.trim() || null,
                    idempotency_key: correctionKeysRef.current[family],
                },
                'Your current workspace role cannot draft corrections.',
            );
            correctionKeysRef.current[family] = crypto.randomUUID();
            setOutcome(response.outcome);
            setSelectedGroupKey(response.outcome.aggregation.feedback_group_key);
            await reloadAfterMutation();
        } catch (error) {
            setActionError(error instanceof Error ? error.message : String(error));
        } finally {
            setPending(null);
        }
    };

    const negativeKey = (scope: string) => {
        const existing = negativeKeysRef.current.get(scope);
        if (existing) return existing;
        const created = crypto.randomUUID();
        negativeKeysRef.current.set(scope, created);
        return created;
    };

    const submitNotThis = async (
        family: RuleFeedbackActionFamily,
        value: RuleFeedbackValue,
        proposalItemId: string | null,
        scope: string,
    ) => {
        if (!negativeEligibility.allowed || pending || !valueIsExplicit(value)) return;
        setPending(`not-this-${scope}`);
        setActionError(null);
        setOutcome(null);
        setNegativeOutcome(null);
        try {
            const response = await postWorkspaceJson<NegativeFeedbackResponse>(
                slug,
                `/ingestion/items/${encodeURIComponent(item.id)}/not-this`,
                {
                    action_family: family,
                    ...payloadForValue(family, value),
                    proposal_item_id: proposalItemId,
                    reason: reason.trim() || null,
                    idempotency_key: negativeKey(scope),
                },
                'Your current workspace role cannot record correction feedback.',
            );
            negativeKeysRef.current.delete(scope);
            setNegativeOutcome(response.outcome);
            setSelectedGroupKey(response.outcome.feedback.feedback_group_key);
            await reloadAfterMutation();
        } catch (error) {
            setActionError(error instanceof Error ? error.message : String(error));
        } finally {
            setPending(null);
        }
    };

    const outcomeMessages = outcome ? correctionOutcomeMessages(outcome) : [];
    const aggregationCopy = outcome ? aggregationStatusCopy(outcome.aggregation) : null;
    const categoryValue = assignmentValueForFamily(assignment, 'assign_category');
    const partyValue = assignmentValueForFamily(assignment, 'assign_party');
    const tagsValue = assignmentValueForFamily(assignment, 'add_tag');

    return (
        <div className="space-y-4">
            <div className="rounded-xl border border-sky-200 bg-sky-50 px-3 py-3 text-sm text-sky-950 dark:border-sky-900/70 dark:bg-sky-950/35 dark:text-sky-100">
                <div className="flex items-start gap-2">
                    <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
                    <p>
                        Corrections mutate staging explicitly and become audit feedback. Tag correction replaces the{' '}
                        <strong>entire exact tag set</strong>; it is not an additive tag editor. Learned candidates
                        remain inert until separate human approval and enablement.
                    </p>
                </div>
            </div>

            {!detailLoaded ? (
                <div className="flex items-center gap-2 rounded-lg bg-slate-50 px-3 py-2 text-sm text-slate-600 dark:bg-slate-950/50 dark:text-slate-300">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    {detailLoading
                        ? 'Loading current staging assignment before correction…'
                        : 'Current staging assignment unavailable.'}
                </div>
            ) : (
                <dl className="grid gap-3 sm:grid-cols-3">
                    <Field label="Current category">{feedbackValueLabel(categoryValue, labels)}</Field>
                    <Field label="Current party">{feedbackValueLabel(partyValue, labels)}</Field>
                    <Field label="Current exact tag set">{feedbackValueLabel(tagsValue, labels)}</Field>
                    <Field label="Assignment version">{assignment?.assignment_version ?? <EmptyValue />}</Field>
                    <Field label="Envelope account scope">
                        {financialAccountName(envelope?.financial_account_id ?? null)}
                    </Field>
                    <Field label="Correction authority">
                        {canDraftJournals(workspaceRole)
                            ? `Available for ${workspaceRole}`
                            : `Read-only for ${workspaceRole ?? 'unknown role'}`}
                    </Field>
                </dl>
            )}

            {!eligibility.correctable && (
                <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-950 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                    <div className="flex items-start gap-2">
                        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                        <p>{eligibility.reason}</p>
                    </div>
                </div>
            )}
            {!negativeEligibility.allowed && (
                <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-950 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                    {negativeEligibility.reason}
                </div>
            )}
            {negativeEligibility.allowed && !eligibility.correctable && (
                <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-700 dark:border-slate-800 dark:bg-slate-950/35 dark:text-slate-300">
                    Staging correction is unavailable for the reason above, but explicit not-this feedback remains
                    available where the backend supports it. Negative feedback is durable audit evidence and never
                    mutates the row.
                </div>
            )}
            {partyError && <ErrorPanel title="Party choices unavailable" message={partyError} />}
            {actionError && <ErrorPanel title="Correction feedback was not accepted" message={actionError} />}

            {(outcome || negativeOutcome) && (
                <div
                    className="rounded-xl border border-emerald-200 bg-emerald-50 px-3 py-3 text-sm text-emerald-950 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-100"
                    role="status"
                >
                    <div className="flex items-start gap-2">
                        <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
                        <div className="min-w-0 flex-1">
                            {outcome ? (
                                <>
                                    <p className="font-bold">
                                        {outcome.idempotent_replay
                                            ? 'Stored correction outcome replayed'
                                            : 'Manual correction recorded'}
                                    </p>
                                    {outcomeMessages.map((message) => (
                                        <p key={message} className="mt-1">
                                            {message}
                                        </p>
                                    ))}
                                    {aggregationCopy && (
                                        <p className="mt-1">
                                            <strong>{aggregationCopy.title}:</strong> {aggregationCopy.body}
                                        </p>
                                    )}
                                    {outcome.aggregation.candidate && (
                                        <p className="mt-1">
                                            Candidate:{' '}
                                            <Link
                                                href={workspacePath(
                                                    slug,
                                                    `/rules?rule=${encodeURIComponent(outcome.aggregation.candidate.rule_id)}`,
                                                )}
                                                className="font-semibold underline decoration-emerald-300 underline-offset-2 focus:outline-none focus:ring-2 focus:ring-emerald-400"
                                            >
                                                {outcome.aggregation.candidate.status} ·{' '}
                                                {shortHash(outcome.aggregation.candidate.canonical_sha256, 10)}
                                            </Link>
                                        </p>
                                    )}
                                </>
                            ) : (
                                <p className="font-bold">
                                    {negativeOutcome?.idempotent_replay
                                        ? 'Stored negative-feedback outcome replayed'
                                        : 'Negative feedback recorded as durable audit evidence'}
                                </p>
                            )}
                        </div>
                    </div>
                </div>
            )}

            <div className="grid gap-3 xl:grid-cols-3">
                <section className="min-w-0 rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                    <h4 className="text-sm font-bold text-slate-900 dark:text-slate-100">Correct category</h4>
                    <div className="mt-2">
                        <Combobox
                            ariaLabel="Correct category target"
                            options={accountOptions}
                            value={categoryId}
                            onChange={setCategoryId}
                            placeholder={accounts ? 'Choose category or clear' : 'Loading categories…'}
                            searchPlaceholder="Search categories…"
                            emptyText="No active category matches"
                            allowClear
                            disabled={correctionDisabled || !accounts}
                        />
                    </div>
                    <div className="mt-2 flex flex-wrap gap-2">
                        <button
                            type="button"
                            onClick={() => void submitCorrection('assign_category')}
                            disabled={correctionDisabled}
                            className={primaryButton}
                        >
                            {pending === 'correct-assign_category' && <Loader2 className="h-4 w-4 animate-spin" />}
                            Apply exact category
                        </button>
                        {valueIsExplicit(categoryValue) && (
                            <button
                                type="button"
                                onClick={() =>
                                    void submitNotThis('assign_category', categoryValue, null, 'assignment-category')
                                }
                                disabled={notThisDisabled}
                                className={dangerButton}
                            >
                                <ThumbsDown className="h-3.5 w-3.5" /> Not this current category
                            </button>
                        )}
                    </div>
                </section>

                <section className="min-w-0 rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                    <h4 className="text-sm font-bold text-slate-900 dark:text-slate-100">Correct party</h4>
                    <div className="mt-2">
                        <Combobox
                            ariaLabel="Correct party target"
                            options={partyOptions}
                            value={partyId}
                            onChange={setPartyId}
                            placeholder={parties ? 'Choose party or clear' : 'Loading parties…'}
                            searchPlaceholder="Search parties…"
                            emptyText="No active party matches"
                            allowClear
                            disabled={correctionDisabled || !parties}
                        />
                    </div>
                    <div className="mt-2 flex flex-wrap gap-2">
                        <button
                            type="button"
                            onClick={() => void submitCorrection('assign_party')}
                            disabled={correctionDisabled}
                            className={primaryButton}
                        >
                            {pending === 'correct-assign_party' && <Loader2 className="h-4 w-4 animate-spin" />}
                            Apply exact party
                        </button>
                        {valueIsExplicit(partyValue) && (
                            <button
                                type="button"
                                onClick={() => void submitNotThis('assign_party', partyValue, null, 'assignment-party')}
                                disabled={notThisDisabled}
                                className={dangerButton}
                            >
                                <ThumbsDown className="h-3.5 w-3.5" /> Not this current party
                            </button>
                        )}
                    </div>
                </section>

                <section className="min-w-0 rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                    <h4 className="text-sm font-bold text-slate-900 dark:text-slate-100">Correct exact tag set</h4>
                    <label className="mt-2 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                        Final comma-separated tags
                        <input
                            value={tagsText}
                            onChange={(event) => setTagsText(event.target.value)}
                            disabled={correctionDisabled}
                            className={`${inputClass} mt-1`}
                            placeholder="vendor-trusted, recurring"
                            aria-label="Final exact tag set"
                        />
                    </label>
                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                        Empty input means the final set has no tags. Backend normalization may fold case and whitespace.
                    </p>
                    <div className="mt-2 flex flex-wrap gap-2">
                        <button
                            type="button"
                            onClick={() => void submitCorrection('add_tag')}
                            disabled={correctionDisabled}
                            className={primaryButton}
                        >
                            {pending === 'correct-add_tag' && <Loader2 className="h-4 w-4 animate-spin" />}
                            Replace exact tag set
                        </button>
                        {valueIsExplicit(tagsValue) && (
                            <button
                                type="button"
                                onClick={() => void submitNotThis('add_tag', tagsValue, null, 'assignment-tags')}
                                disabled={notThisDisabled}
                                className={dangerButton}
                            >
                                <ThumbsDown className="h-3.5 w-3.5" /> Not this exact tag set
                            </button>
                        )}
                    </div>
                </section>
            </div>

            <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                Optional feedback reason (stored in audit history)
                <textarea
                    value={reason}
                    onChange={(event) => setReason(event.target.value)}
                    disabled={!canDraftJournals(workspaceRole) || pending !== null}
                    maxLength={1024}
                    rows={2}
                    className={`${inputClass} mt-1 resize-y`}
                    placeholder="Why is this correction or negative feedback accurate?"
                />
            </label>

            {openEffects.length > 0 && (
                <section className="rounded-xl border border-amber-200 bg-amber-50 p-3 dark:border-amber-900/70 dark:bg-amber-950/25">
                    <h4 className="text-sm font-bold text-amber-950 dark:text-amber-100">
                        Open proposal effects on this row
                    </h4>
                    <p className="mt-1 text-xs text-amber-900 dark:text-amber-200">
                        Not-this here records negative evidence against the active proposal effect. Tag effects are
                        additive unions, not final exact tag sets. Negative feedback does not silently suppress or
                        mutate the proposal.
                    </p>
                    <div className="mt-3 space-y-2">
                        {openEffects.map((effect) => {
                            const family = effect.action_family as RuleFeedbackActionFamily;
                            if (!['assign_category', 'assign_party', 'add_tag'].includes(family)) return null;
                            const value = proposalEffectValue(family, effect.effect);
                            if (!value) return null;
                            return (
                                <div
                                    key={effect.proposal_item_id}
                                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-white px-3 py-2 text-sm dark:bg-slate-900"
                                >
                                    <div className="min-w-0">
                                        <p className="font-semibold text-slate-900 dark:text-slate-100">
                                            {family === 'add_tag' ? 'tag addition' : familyLabel(family)} ·{' '}
                                            {proposalEffectValueLabel(family, value, labels)}
                                        </p>
                                        <p className="text-xs text-slate-500 dark:text-slate-400">
                                            proposal {shortHash(effect.proposal_id, 8)} ·{' '}
                                            {stateLabel(effect.proposal_status)} · item{' '}
                                            {shortHash(effect.proposal_item_id, 8)}
                                        </p>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() =>
                                            void submitNotThis(
                                                family,
                                                value,
                                                effect.proposal_item_id,
                                                `proposal-${effect.proposal_item_id}`,
                                            )
                                        }
                                        disabled={notThisDisabled}
                                        className={dangerButton}
                                    >
                                        <ThumbsDown className="h-3.5 w-3.5" />{' '}
                                        {family === 'add_tag'
                                            ? 'Not this additive tag effect'
                                            : 'Not this proposed value'}
                                    </button>
                                </div>
                            );
                        })}
                    </div>
                </section>
            )}

            <section className="space-y-3">
                <div className="flex items-center justify-between gap-2">
                    <h4 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-slate-100">
                        <MessageSquarePlus className="h-4 w-4 text-[#2a9d8f]" /> Append-only feedback history
                    </h4>
                    {feedbackLoading && (
                        <Loader2
                            className="h-4 w-4 animate-spin text-slate-400"
                            aria-label="Refreshing feedback history"
                        />
                    )}
                </div>
                {feedbackError && <ErrorPanel title="Feedback history unavailable" message={feedbackError} />}
                <FeedbackTimeline
                    events={events}
                    labels={labels}
                    financialAccountName={financialAccountName}
                    selectedGroupKey={selectedGroupKey}
                    onSelectGroup={setSelectedGroupKey}
                />
            </section>

            <FeedbackGroupSummary
                slug={slug}
                groupKey={selectedGroupKey}
                refreshNonce={groupRefreshNonce}
                labelers={labels}
                financialAccounts={financialAccounts ?? []}
            />
        </div>
    );
}
