import { Link } from '@inertiajs/react';
import {
    AlertTriangle,
    ArrowRight,
    CheckCircle2,
    ExternalLink,
    Landmark,
    Loader2,
    RefreshCw,
    ShieldAlert,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import {
    bankCommitEligibility,
    latestBankCommitOutcomeEvidence,
    outcomeHasJournalLinkage,
    type BankImportReferenceDetails,
    type StagedBankImportCommitResponse,
    type StagedBankImportCommitRowResult,
} from '@/components/review/bankCommit';
import { postWorkspaceJson } from '@/components/review/api';
import { EmptyValue, Field, StateBadge, formatDateTime, stateLabel } from '@/components/review/ingestionUi';
import { Combobox } from '@/components/ui/Combobox';
import type {
    AccountItem,
    FinancialAccountOption,
    IngestionEnvelope,
    IngestionEvent,
    IngestionItem,
    WorkspaceRole,
} from '@/types/books';
import { workspacePath } from '@/types/books';

export interface IngestionCompatibilityState {
    mode: string;
    capabilities: {
        legacy_direct_commit_permitted: boolean;
        staging_ingestion_permitted: boolean;
        staging_commit_bridge_permitted: boolean;
        staging_commit_bridge_available: boolean;
        shadow_comparison_expected: boolean;
        shadow_comparison_active: boolean;
    };
}

function canDraftJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant' || role === 'bookkeeper';
}

function canPostJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}

function commitStatusCopy(item: IngestionItem): {
    title: string;
    body: string;
    tone: 'neutral' | 'good' | 'warn' | 'bad';
} {
    switch (item.commit_state) {
        case 'ready_to_commit':
            return {
                title: 'Ready to commit (advisory)',
                body: 'The stored state is advisory only. The server revalidates approval, account scope, compatibility, permissions, shape, dedupe, and conflicts inside the commit transaction.',
                tone: 'good',
            };
        case 'commit_in_progress':
            return {
                title: 'Commit in progress',
                body: 'A backend commit transaction currently owns this row. Wait for the outcome rather than starting another commit.',
                tone: 'warn',
            };
        case 'journal_draft_committed':
            return {
                title: 'Draft journal linked',
                body: 'The commit bridge created or replayed a draft journal. Draft and posted journals are distinct; posting remains an explicit journal workflow action.',
                tone: 'good',
            };
        case 'journal_post_committed':
            return {
                title: 'Posted or terminal journal linked',
                body: 'The row is linked to a posted or otherwise terminal journal outcome. Corrections belong in the journal reversal/amendment workflow, not by recommitting this staged row.',
                tone: 'good',
            };
        case 'commit_failed':
            return {
                title: 'Commit failed with a stable reason',
                body: 'The last commit attempt failed without creating journal linkage. Correct the cause, then explicitly retry; the server will revalidate rather than trusting this display.',
                tone: 'bad',
            };
        case 'commit_not_applicable':
            return {
                title: 'Commit not applicable',
                body: 'This row is rejected, removed, quarantined, or intentionally outside the commit path. No commit action is available.',
                tone: 'neutral',
            };
        case 'statement_line_committed':
            return {
                title: 'Statement line linked',
                body: 'This row belongs to the reconciliation commit path and already has statement-line linkage.',
                tone: 'good',
            };
        default:
            return {
                title: 'Not ready to commit',
                body: 'Validation, user input, provenance, or approval is incomplete. No commit action is available while the row remains not ready.',
                tone: 'neutral',
            };
    }
}

function toneClasses(tone: 'neutral' | 'good' | 'warn' | 'bad'): string {
    if (tone === 'good') {
        return 'border-emerald-200 bg-emerald-50 text-emerald-900 dark:border-emerald-900/60 dark:bg-emerald-950/35 dark:text-emerald-100';
    }
    if (tone === 'warn') {
        return 'border-amber-200 bg-amber-50 text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/35 dark:text-amber-100';
    }
    if (tone === 'bad') {
        return 'border-rose-200 bg-rose-50 text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100';
    }
    return 'border-slate-200 bg-slate-50 text-slate-700 dark:border-slate-800 dark:bg-slate-950/50 dark:text-slate-300';
}

function JournalLink({
    slug,
    journalId,
    entryNumber,
    status,
}: {
    slug: string;
    journalId: string;
    entryNumber?: string | null;
    status?: string | null;
}) {
    return (
        <Link
            href={workspacePath(slug, `/transactions/${journalId}`)}
            className="inline-flex max-w-full items-center gap-1.5 rounded-md font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:text-emerald-300 dark:hover:text-emerald-200"
        >
            <span className="truncate">{entryNumber ?? journalId}</span>
            {status && (
                <span className="text-xs font-medium text-slate-500 dark:text-slate-400">({stateLabel(status)})</span>
            )}
            <ExternalLink className="h-3.5 w-3.5 shrink-0" />
        </Link>
    );
}

function ReferenceOutcome({
    slug,
    label,
    details,
}: {
    slug: string;
    label: string;
    details: BankImportReferenceDetails | null | undefined;
}) {
    if (!details) return null;
    return (
        <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-950 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
            <p className="font-semibold">{label}</p>
            {details.message && <p className="mt-1 wrap-anywhere">{details.message}</p>}
            <dl className="mt-2 grid gap-2 text-xs sm:grid-cols-2">
                {details.code && (
                    <div>
                        <dt className="font-semibold uppercase opacity-75">Reference code</dt>
                        <dd className="font-mono wrap-anywhere">{details.code}</dd>
                    </div>
                )}
                {details.existing_entry_number && (
                    <div>
                        <dt className="font-semibold uppercase opacity-75">Existing journal</dt>
                        <dd>
                            {details.existing_journal_id ? (
                                <JournalLink
                                    slug={slug}
                                    journalId={details.existing_journal_id}
                                    entryNumber={details.existing_entry_number}
                                    status={details.existing_status}
                                />
                            ) : (
                                details.existing_entry_number
                            )}
                        </dd>
                    </div>
                )}
                {details.mismatched_fields && details.mismatched_fields.length > 0 && (
                    <div className="sm:col-span-2">
                        <dt className="font-semibold uppercase opacity-75">Mismatched fields</dt>
                        <dd>{details.mismatched_fields.join(', ')}</dd>
                    </div>
                )}
            </dl>
            {details.correction && (
                <p className="mt-2 text-xs leading-relaxed wrap-anywhere">Handoff: {details.correction}</p>
            )}
        </div>
    );
}

export function BankCommitPanel({
    slug,
    item,
    envelope,
    events,
    accounts,
    financialAccounts,
    compatibility,
    compatibilityError,
    accountsError,
    workspaceRole,
    onDetailReload,
    onQueueChanged,
}: {
    slug: string;
    item: IngestionItem;
    envelope: IngestionEnvelope | null;
    events: IngestionEvent[];
    accounts: AccountItem[] | null;
    financialAccounts: FinancialAccountOption[] | null;
    compatibility: IngestionCompatibilityState | null;
    compatibilityError: string | null;
    accountsError: string | null;
    workspaceRole: WorkspaceRole | undefined;
    onDetailReload: () => Promise<void>;
    onQueueChanged: () => void;
}) {
    const [defaultCategoryId, setDefaultCategoryId] = useState('');
    const [postImmediately, setPostImmediately] = useState(false);
    const [committing, setCommitting] = useState(false);
    const [commitError, setCommitError] = useState<string | null>(null);
    const [lastResult, setLastResult] = useState<StagedBankImportCommitRowResult | null>(null);

    useEffect(() => {
        setDefaultCategoryId('');
        setPostImmediately(false);
        setCommitting(false);
        setCommitError(null);
        setLastResult(null);
    }, [item.id]);

    const financialAccount = useMemo(
        () => financialAccounts?.find((account) => account.id === envelope?.financial_account_id) ?? null,
        [financialAccounts, envelope?.financial_account_id],
    );
    const categoryOptions = useMemo(
        () =>
            (accounts ?? [])
                .filter((account) => account.is_active !== false && account.id !== financialAccount?.account_id)
                .map((account) => ({
                    value: account.id,
                    label: account.account_number ? `${account.account_number} · ${account.name}` : account.name,
                    group: account.account_type,
                })),
        [accounts, financialAccount?.account_id],
    );
    const evidence = useMemo(() => latestBankCommitOutcomeEvidence(events), [events]);
    const canDraft = canDraftJournals(workspaceRole);
    const canPost = canPostJournals(workspaceRole);
    const eligibility = bankCommitEligibility({
        item,
        envelope,
        canDraft,
        bridgePermitted: compatibility?.capabilities.staging_commit_bridge_permitted === true,
    });
    const unavailableReason = compatibilityError
        ? `Compatibility state could not be loaded: ${compatibilityError}`
        : compatibility === null
          ? 'Compatibility state is unavailable, so commit eligibility cannot be evaluated.'
          : eligibility.reason;
    const status = commitStatusCopy(item);
    const outcome = lastResult?.outcome ?? evidence?.outcome;
    const outcomeIsLinked = outcomeHasJournalLinkage(outcome);
    const outcomeJournalId =
        item.committed_journal_id ?? (outcomeIsLinked ? (lastResult?.journal_id ?? evidence?.journalId ?? null) : null);
    const outcomeEntryNumber =
        item.committed_entry_number ??
        (outcomeIsLinked ? (lastResult?.entry_number ?? evidence?.entryNumber ?? null) : null);
    const outcomeJournalStatus =
        item.committed_journal_status ??
        (outcomeIsLinked ? (lastResult?.journal_status ?? evidence?.journalStatus ?? null) : null);
    const actionRequiresPostPermission = postImmediately && !canPost;
    const actionDisabled =
        committing ||
        !eligibility.action ||
        !defaultCategoryId ||
        actionRequiresPostPermission ||
        categoryOptions.length === 0;

    const commit = async () => {
        if (!eligibility.action || !envelope || !defaultCategoryId || committing) return;
        setCommitting(true);
        setCommitError(null);
        try {
            const response = await postWorkspaceJson<StagedBankImportCommitResponse>(
                slug,
                '/ingestion/bank-import-commits',
                {
                    envelope_id: envelope.id,
                    item_ids: [item.id],
                    default_category_id: defaultCategoryId,
                    post: postImmediately,
                },
                'Your current workspace role cannot commit staged bank rows.',
            );
            const result =
                response.commit.results.find((row) => row.item_id === item.id) ?? response.commit.results[0] ?? null;
            setLastResult(result);
            await onDetailReload();
            onQueueChanged();
        } catch (error) {
            setCommitError(error instanceof Error ? error.message : String(error));
            await onDetailReload().catch(() => undefined);
            onQueueChanged();
        } finally {
            setCommitting(false);
        }
    };

    return (
        <div className="space-y-4">
            <div className={`rounded-xl border px-3 py-3 ${toneClasses(status.tone)}`}>
                <div className="flex flex-wrap items-center gap-2">
                    {status.tone === 'bad' ? (
                        <ShieldAlert className="h-4 w-4 shrink-0" />
                    ) : status.tone === 'good' ? (
                        <CheckCircle2 className="h-4 w-4 shrink-0" />
                    ) : (
                        <AlertTriangle className="h-4 w-4 shrink-0" />
                    )}
                    <p className="text-sm font-semibold">{status.title}</p>
                    <StateBadge axis="commit" value={item.commit_state} />
                </div>
                <p className="mt-1 text-sm leading-relaxed">{status.body}</p>
                {committing && (
                    <p role="status" className="mt-2 flex items-center gap-2 text-sm font-medium">
                        <Loader2 className="h-4 w-4 animate-spin" />
                        Commit request in progress; the backend transaction owns this row while it runs.
                    </p>
                )}
            </div>

            {item.commit_failure_reason && (
                <div
                    role="alert"
                    className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-sm text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100"
                >
                    <p className="font-semibold">Stable failure reason</p>
                    <p className="mt-1 wrap-anywhere">{item.commit_failure_reason}</p>
                </div>
            )}

            {(outcome || outcomeJournalId) && (
                <div className="rounded-lg border border-slate-200 bg-white px-3 py-3 dark:border-slate-800 dark:bg-slate-900">
                    <div className="flex flex-wrap items-center gap-2">
                        <Landmark className="h-4 w-4 text-[#2a9d8f]" />
                        <p className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                            Latest bank-import outcome{outcome ? `: ${stateLabel(outcome)}` : ''}
                        </p>
                        {(lastResult?.replayed || evidence?.replayed) && (
                            <span className="rounded-md border border-sky-200 bg-sky-50 px-1.5 py-0.5 text-[10px] font-semibold text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200">
                                exact replay
                            </span>
                        )}
                    </div>
                    {(lastResult?.error || evidence?.error) && (
                        <p className="mt-2 text-sm wrap-anywhere text-slate-700 dark:text-slate-300">
                            {lastResult?.error ?? evidence?.error}
                        </p>
                    )}
                    {outcomeJournalId && (
                        <p className="mt-2 text-sm text-slate-700 dark:text-slate-300">
                            Journal:{' '}
                            <JournalLink
                                slug={slug}
                                journalId={outcomeJournalId}
                                entryNumber={outcomeEntryNumber}
                                status={outcomeJournalStatus}
                            />
                        </p>
                    )}
                    {evidence && evidence.warnings.length > 0 && (
                        <ul className="mt-2 list-inside list-disc text-xs text-amber-800 dark:text-amber-200">
                            {evidence.warnings.map((warning) => (
                                <li key={warning}>{warning}</li>
                            ))}
                        </ul>
                    )}
                </div>
            )}

            <ReferenceOutcome slug={slug} label="Strong-reference duplicate handoff" details={evidence?.duplicate} />
            <ReferenceOutcome slug={slug} label="Strong-reference conflict handoff" details={evidence?.conflict} />
            {(evidence?.duplicate || evidence?.conflict) && (
                <p className="text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                    This surface does not invent a resolution action. Open the linked existing journal or correct the
                    source/category scope through the appropriate workflow, then use explicit retry only when the row is
                    still eligible.
                </p>
            )}

            {accountsError && (
                <div
                    role="alert"
                    className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100"
                >
                    Category accounts could not be loaded: {accountsError}
                </div>
            )}

            {eligibility.action ? (
                <div className="rounded-xl border border-emerald-200 bg-emerald-50/60 px-3 py-3 dark:border-emerald-900/60 dark:bg-emerald-950/20">
                    <div className="flex items-start gap-2">
                        <Landmark className="mt-0.5 h-4 w-4 shrink-0 text-[#1f7a6f] dark:text-emerald-300" />
                        <div className="min-w-0 flex-1">
                            <p className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                {eligibility.action === 'retry' ? 'Retry this row commit' : 'Commit this row'}
                            </p>
                            <p className="mt-1 text-xs leading-relaxed text-slate-600 dark:text-slate-300">
                                Explicit single-row commit only. Nothing auto-commits or auto-posts. The selected
                                category is the fallback when the staged row has no approved category assignment; final
                                eligibility is always recomputed server-side.
                            </p>
                        </div>
                    </div>
                    <div className="mt-3 grid gap-3 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-end">
                        <div>
                            <label
                                htmlFor={`commit-category-${item.id}`}
                                className="mb-1 block text-[11px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400"
                            >
                                Fallback category
                            </label>
                            <Combobox
                                id={`commit-category-${item.id}`}
                                options={categoryOptions}
                                value={defaultCategoryId}
                                onChange={setDefaultCategoryId}
                                placeholder={
                                    categoryOptions.length === 0 ? 'No categories available' : 'Select category'
                                }
                                searchPlaceholder="Search accounts…"
                                emptyText="No matching accounts"
                                disabled={committing || categoryOptions.length === 0}
                                ariaLabel="Fallback category for staged bank commit"
                            />
                        </div>
                        <label className="flex min-h-10 items-center gap-2 text-sm text-slate-700 dark:text-slate-200">
                            <input
                                type="checkbox"
                                checked={postImmediately}
                                onChange={(event) => setPostImmediately(event.target.checked)}
                                disabled={committing || !canPost}
                                className="h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f] disabled:opacity-50"
                            />
                            <span>
                                Post immediately
                                {!canPost && (
                                    <span className="block text-xs text-slate-500">requires posting permission</span>
                                )}
                            </span>
                        </label>
                    </div>
                    <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                        <p className="text-xs text-slate-500 dark:text-slate-400">
                            {financialAccount
                                ? `Bank scope: ${financialAccount.name} · ${financialAccount.currency_code}`
                                : 'Bank scope unavailable'}
                        </p>
                        <button
                            type="button"
                            onClick={() => void commit()}
                            disabled={actionDisabled}
                            className="inline-flex min-h-10 cursor-pointer items-center justify-center gap-2 rounded-md bg-[#2a9d8f] px-4 py-2 text-sm font-semibold text-white hover:bg-[#238a7e] focus:ring-2 focus:ring-[#2a9d8f] focus:ring-offset-2 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 dark:focus:ring-offset-slate-900"
                        >
                            {committing ? (
                                <Loader2 className="h-4 w-4 animate-spin" />
                            ) : eligibility.action === 'retry' ? (
                                <RefreshCw className="h-4 w-4" />
                            ) : (
                                <ArrowRight className="h-4 w-4" />
                            )}
                            {committing
                                ? 'Committing…'
                                : `${eligibility.action === 'retry' ? 'Retry commit' : 'Commit'}${postImmediately ? ' and post' : ' as draft'}`}
                        </button>
                    </div>
                    {!defaultCategoryId && (
                        <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                            Choose a fallback category to enable the explicit commit action.
                        </p>
                    )}
                </div>
            ) : (
                <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-600 dark:border-slate-800 dark:bg-slate-950/50 dark:text-slate-300">
                    <span className="font-semibold">No commit action available.</span> {unavailableReason} Readiness and
                    eligibility are recomputed server-side; this display never authorizes a commit by itself.
                </div>
            )}

            {commitError && (
                <div
                    role="alert"
                    className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-sm wrap-anywhere text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100"
                >
                    Commit request rejected: {commitError}
                </div>
            )}

            <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                <Field label="Journal link" mono>
                    {item.committed_journal_id ? (
                        <JournalLink
                            slug={slug}
                            journalId={item.committed_journal_id}
                            entryNumber={item.committed_entry_number}
                            status={item.committed_journal_status}
                        />
                    ) : (
                        'No journal link recorded'
                    )}
                </Field>
                <Field label="Journal status">{item.committed_journal_status ?? <EmptyValue />}</Field>
                <Field label="Entry number">{item.committed_entry_number ?? <EmptyValue />}</Field>
                <Field label="Statement line link" mono>
                    {item.committed_statement_line_id ?? 'No statement line link recorded'}
                </Field>
                <Field label="Reconciliation link" mono>
                    {item.committed_reconciliation_id ?? 'No reconciliation link recorded'}
                </Field>
                <Field label="Commit source">{item.commit_source ?? <EmptyValue />}</Field>
                <Field label="Commit failure">{item.commit_failure_reason ?? 'No failure recorded'}</Field>
                <Field label="Commit applied">{formatDateTime(item.commit_applied_at)}</Field>
                <Field label="Compatibility mode">
                    {compatibility ? stateLabel(compatibility.mode) : <EmptyValue />}
                </Field>
            </dl>
        </div>
    );
}
