import { Link } from '@inertiajs/react';
import {
    AlertTriangle,
    ArrowRight,
    CheckCircle2,
    ExternalLink,
    FileSearch,
    Landmark,
    Loader2,
    RefreshCw,
    ShieldAlert,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { ApiRequestError, fetchWorkspaceJson, postWorkspaceJson } from '@/components/review/api';
import { normalizedBBoxEvidence, numericConfidence } from '@/components/review/extractionEvidence';
import { EmptyValue, Field, StateBadge, formatDateTime, stateLabel } from '@/components/review/ingestionUi';
import type { IngestionCompatibilityState } from '@/components/review/BankCommitPanel';
import {
    latestReconciliationCommitOutcomeEvidence,
    outcomeHasStatementLinkage,
    reconciliationCommitEligibility,
    reconciliationFailureKind,
    type StagedReconciliationCommitResponse,
    type StagedReconciliationCommitRowResult,
} from '@/components/review/reconciliationCommit';
import { Combobox } from '@/components/ui/Combobox';
import type {
    FinancialAccountOption,
    IngestionEnvelope,
    IngestionEvent,
    IngestionItem,
    ReconciliationSummary,
    WorkspaceRole,
} from '@/types/books';
import { workspacePath } from '@/types/books';

interface ReconciliationsResponse {
    reconciliations: ReconciliationSummary[];
}

function canReconcile(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant' || role === 'bookkeeper';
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
                body: 'The stored state is advisory only. The server revalidates approval, extraction provenance, account scope, compatibility, permissions, row shape, deterministic external identity, replay, period, and statement-period bounds inside the commit transaction.',
                tone: 'good',
            };
        case 'commit_in_progress':
            return {
                title: 'Commit in progress',
                body: 'A backend commit transaction currently owns this row. Wait for the statement-line outcome rather than starting another commit.',
                tone: 'warn',
            };
        case 'statement_line_committed':
            return {
                title: 'Statement line linked',
                body: 'The row has terminal statement-line and reconciliation linkage. Exact replay is read-only recognition; corrections belong in reconciliation workflows, never by rewriting this staged row.',
                tone: 'good',
            };
        case 'commit_failed':
            return {
                title: 'Commit failed with a stable reason',
                body: 'The last commit attempt failed without creating statement-line linkage. Correct the cause, then explicitly retry; the server will revalidate rather than trusting this display.',
                tone: 'bad',
            };
        case 'commit_not_applicable':
            return {
                title: 'Commit not applicable',
                body: 'This row is rejected, removed, quarantined, or intentionally outside the commit path. No commit action is available.',
                tone: 'neutral',
            };
        default:
            return {
                title: 'Not ready to commit',
                body: 'Extraction validation, user input, provenance, or approval is incomplete. No commit action is available while the row remains not ready.',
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

function ReconciliationLink({ slug, reconciliationId }: { slug: string; reconciliationId: string }) {
    return (
        <Link
            href={workspacePath(slug, `/reconciliations/${reconciliationId}`)}
            className="inline-flex max-w-full items-center gap-1.5 rounded-md font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:text-emerald-300 dark:hover:text-emerald-200"
        >
            <span className="truncate">Open reconciliation</span>
            <ExternalLink className="h-3.5 w-3.5 shrink-0" />
        </Link>
    );
}

function failureHandoff(error: string | null | undefined): { title: string; body: string } | null {
    switch (reconciliationFailureKind(error)) {
        case 'external_conflict':
            return {
                title: 'External-line conflict handoff',
                body: 'A statement line with the same deterministic extraction external ID already exists with different content. This surface does not overwrite or merge it. Review the linked reconciliation/statement data outside this lane, correct the source or reconciliation scope through the appropriate workflow, then use explicit retry only if the row remains eligible.',
            };
        case 'period_locked':
            return {
                title: 'Period-lock handoff',
                body: 'The row date is inside a closed books period. New statement-line writes are blocked. Use the authorized period/reconciliation workflow to correct the period or source date; terminal committed rows are never rewritten by retry.',
            };
        case 'outside_period':
            return {
                title: 'Statement-period handoff',
                body: 'The row date is outside the selected reconciliation statement period. Choose or configure the correct in-progress reconciliation through the reconciliation workflow; committed lines can constrain later reconfiguration.',
            };
        case 'other':
            return null;
    }
}

export function ReconciliationCommitPanel({
    slug,
    item,
    envelope,
    events,
    financialAccounts,
    compatibility,
    compatibilityError,
    workspaceRole,
    evidenceAnchorId,
    onDetailReload,
    onQueueChanged,
}: {
    slug: string;
    item: IngestionItem;
    envelope: IngestionEnvelope | null;
    events: IngestionEvent[];
    financialAccounts: FinancialAccountOption[] | null;
    compatibility: IngestionCompatibilityState | null;
    compatibilityError: string | null;
    workspaceRole: WorkspaceRole | undefined;
    evidenceAnchorId: string;
    onDetailReload: () => Promise<void>;
    onQueueChanged: () => void;
}) {
    const [reconciliationId, setReconciliationId] = useState('');
    const [reconciliations, setReconciliations] = useState<ReconciliationSummary[] | null>(null);
    const [reconciliationsError, setReconciliationsError] = useState<string | null>(null);
    const [reconciliationsLoading, setReconciliationsLoading] = useState(false);
    const [committing, setCommitting] = useState(false);
    const [commitError, setCommitError] = useState<string | null>(null);
    const [replayConflict, setReplayConflict] = useState(false);
    const [lastResult, setLastResult] = useState<StagedReconciliationCommitRowResult | null>(null);

    useEffect(() => {
        setReconciliationId('');
        setCommitting(false);
        setCommitError(null);
        setReplayConflict(false);
        setLastResult(null);
    }, [item.id]);

    useEffect(() => {
        let cancelled = false;
        setReconciliationsLoading(true);
        setReconciliationsError(null);
        fetchWorkspaceJson<ReconciliationsResponse>(slug, '/reconciliations')
            .then((data) => {
                if (!cancelled) setReconciliations(data.reconciliations);
            })
            .catch((error: Error) => {
                if (!cancelled) {
                    setReconciliations([]);
                    setReconciliationsError(error.message);
                }
            })
            .finally(() => {
                if (!cancelled) setReconciliationsLoading(false);
            });
        return () => {
            cancelled = true;
        };
    }, [slug]);

    const financialAccount = useMemo(
        () => financialAccounts?.find((account) => account.id === envelope?.financial_account_id) ?? null,
        [financialAccounts, envelope?.financial_account_id],
    );
    const eligibleReconciliations = useMemo(
        () =>
            (reconciliations ?? []).filter(
                (reconciliation) =>
                    reconciliation.financial_account_id === envelope?.financial_account_id &&
                    reconciliation.status === 'in_progress',
            ),
        [reconciliations, envelope?.financial_account_id],
    );
    const selectedReconciliation =
        eligibleReconciliations.find((reconciliation) => reconciliation.id === reconciliationId) ?? null;
    const reconciliationOptions = eligibleReconciliations.map((reconciliation) => ({
        value: reconciliation.id,
        label: `${reconciliation.statement_start_date} → ${reconciliation.statement_end_date} · ${reconciliation.financial_account_name}`,
    }));

    const status = commitStatusCopy(item);
    const evidence = useMemo(() => latestReconciliationCommitOutcomeEvidence(events), [events]);
    const eligibility = reconciliationCommitEligibility({
        item,
        envelope,
        canReconcile: canReconcile(workspaceRole),
        bridgePermitted: compatibility?.capabilities.staging_commit_bridge_permitted === true,
    });
    const unavailableReason = eligibility.reason ?? 'No explicit commit action is available for the current row state.';
    const outcome = lastResult?.outcome ?? evidence?.outcome;
    const outcomeIsLinked = outcomeHasStatementLinkage(outcome);
    const outcomeStatementLineId =
        item.committed_statement_line_id ??
        (outcomeIsLinked ? (lastResult?.statement_line_id ?? evidence?.statementLineId ?? null) : null);
    const outcomeReconciliationId =
        item.committed_reconciliation_id ??
        (outcomeIsLinked ? (lastResult?.reconciliation_id ?? evidence?.reconciliationId ?? null) : null);
    const failureReason = item.commit_failure_reason ?? lastResult?.error ?? evidence?.error ?? null;
    const handoff = failureHandoff(failureReason);
    const actionDisabled =
        committing ||
        !eligibility.action ||
        !reconciliationId ||
        reconciliationsLoading ||
        Boolean(reconciliationsError) ||
        eligibleReconciliations.length === 0;

    const bbox = normalizedBBoxEvidence(item.bbox);
    const confidence = numericConfidence(item.confidence);
    const evidenceSummary = [
        item.extraction_id ? `extraction ${item.extraction_id}` : 'extraction unavailable',
        item.page === null ? 'page unavailable' : `page ${item.page + 1} (index ${item.page})`,
        bbox.status === 'valid' ? 'bbox present' : bbox.status === 'missing' ? 'bbox missing' : 'bbox invalid',
        confidence === null ? 'confidence unavailable' : `confidence ${confidence.toFixed(3)}`,
    ].join(' · ');

    const commit = async () => {
        if (!eligibility.action || !envelope || !reconciliationId || committing) return;
        setCommitting(true);
        setCommitError(null);
        setReplayConflict(false);
        try {
            const response = await postWorkspaceJson<StagedReconciliationCommitResponse>(
                slug,
                '/ingestion/reconciliation-commits',
                {
                    envelope_id: envelope.id,
                    reconciliation_id: reconciliationId,
                    item_ids: [item.id],
                },
                'Your current workspace role cannot commit staged reconciliation rows.',
            );
            const result =
                response.commit.results.find((row) => row.item_id === item.id) ?? response.commit.results[0] ?? null;
            setLastResult(result);
            await onDetailReload();
            onQueueChanged();
        } catch (error) {
            if (error instanceof ApiRequestError && error.status === 409) setReplayConflict(true);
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

            <div className="rounded-lg border border-sky-200 bg-sky-50 px-3 py-3 text-sm text-sky-950 dark:border-sky-900/70 dark:bg-sky-950/30 dark:text-sky-100">
                <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0">
                        <p className="font-semibold">Extraction evidence context</p>
                        <p className="mt-1 text-xs leading-relaxed wrap-anywhere">{evidenceSummary}</p>
                    </div>
                    <button
                        type="button"
                        onClick={() =>
                            document
                                .getElementById(evidenceAnchorId)
                                ?.scrollIntoView({ behavior: 'smooth', block: 'start' })
                        }
                        className="inline-flex min-h-9 cursor-pointer items-center gap-1.5 rounded-md border border-sky-300 bg-white px-2.5 py-1.5 text-xs font-semibold text-sky-900 hover:bg-sky-100 focus:ring-2 focus:ring-sky-500 focus:outline-none dark:border-sky-800 dark:bg-slate-900 dark:text-sky-100 dark:hover:bg-sky-950/50"
                    >
                        <FileSearch className="h-3.5 w-3.5" />
                        Review extraction evidence
                    </button>
                </div>
                <p className="mt-2 text-xs leading-relaxed text-sky-900/85 dark:text-sky-100/80">
                    Page numbers are human labels; stored extraction indexes remain zero-based. Evidence is audit
                    context and never authorizes a commit by itself.
                </p>
            </div>

            {failureReason && (
                <div
                    role="alert"
                    className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-sm text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100"
                >
                    <p className="font-semibold">Stable failure reason</p>
                    <p className="mt-1 wrap-anywhere">{failureReason}</p>
                </div>
            )}

            {handoff && (
                <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-950 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                    <p className="font-semibold">{handoff.title}</p>
                    <p className="mt-1 text-xs leading-relaxed wrap-anywhere">{handoff.body}</p>
                </div>
            )}

            {(outcome || outcomeStatementLineId || outcomeReconciliationId) && (
                <div className="rounded-lg border border-slate-200 bg-white px-3 py-3 dark:border-slate-800 dark:bg-slate-900">
                    <div className="flex flex-wrap items-center gap-2">
                        <Landmark className="h-4 w-4 text-[#2a9d8f]" />
                        <p className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                            Latest reconciliation outcome{outcome ? `: ${stateLabel(outcome)}` : ''}
                        </p>
                        {(lastResult?.replayed || evidence?.replayed) && (
                            <span className="rounded-md border border-sky-200 bg-sky-50 px-1.5 py-0.5 text-[10px] font-semibold text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200">
                                exact replay · read-only
                            </span>
                        )}
                    </div>
                    {outcome === 'existing' && !lastResult?.replayed && !evidence?.replayed && (
                        <p className="mt-2 text-sm text-slate-700 dark:text-slate-300">
                            Existing statement line recognized; no duplicate line was inserted.
                        </p>
                    )}
                    {(lastResult?.error || evidence?.error) && (
                        <p className="mt-2 text-sm wrap-anywhere text-slate-700 dark:text-slate-300">
                            {lastResult?.error ?? evidence?.error}
                        </p>
                    )}
                    <dl className="mt-3 grid gap-3 sm:grid-cols-2">
                        <Field label="Statement line" mono>
                            {outcomeStatementLineId ?? 'No statement-line link recorded'}
                        </Field>
                        <Field label="Reconciliation">
                            {outcomeReconciliationId ? (
                                <ReconciliationLink slug={slug} reconciliationId={outcomeReconciliationId} />
                            ) : (
                                'No reconciliation link recorded'
                            )}
                        </Field>
                        <Field label="External line identity" mono>
                            {lastResult?.external_id ?? evidence?.externalId ?? item.external_line_id ?? <EmptyValue />}
                        </Field>
                        <Field label="Commit applied">
                            {item.commit_applied_at ? formatDateTime(item.commit_applied_at) : <EmptyValue />}
                        </Field>
                    </dl>
                </div>
            )}

            {reconciliationsError && (
                <div
                    role="alert"
                    className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100"
                >
                    Reconciliations could not be loaded: {reconciliationsError}
                </div>
            )}
            {compatibilityError && (
                <div
                    role="alert"
                    className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100"
                >
                    Compatibility mode could not be loaded: {compatibilityError}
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
                                Explicit single-row commit only. Nothing auto-commits. Choose the in-progress
                                reconciliation that should receive this extraction row; final eligibility is always
                                recomputed server-side.
                            </p>
                        </div>
                    </div>
                    <div className="mt-3">
                        <label
                            htmlFor={`reconciliation-commit-${item.id}`}
                            className="mb-1 block text-[11px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400"
                        >
                            Target reconciliation
                        </label>
                        <Combobox
                            id={`reconciliation-commit-${item.id}`}
                            options={reconciliationOptions}
                            value={reconciliationId}
                            onChange={setReconciliationId}
                            placeholder={
                                reconciliationsLoading
                                    ? 'Loading reconciliations…'
                                    : eligibleReconciliations.length === 0
                                      ? 'No in-progress reconciliation for this account'
                                      : 'Select reconciliation'
                            }
                            searchPlaceholder="Search reconciliations…"
                            emptyText="No matching reconciliations"
                            disabled={committing || reconciliationsLoading || eligibleReconciliations.length === 0}
                            ariaLabel="Target reconciliation for staged statement commit"
                        />
                    </div>
                    <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                        <p className="text-xs text-slate-500 dark:text-slate-400">
                            {financialAccount
                                ? `Bank scope: ${financialAccount.name} · ${financialAccount.currency_code}`
                                : 'Bank scope unavailable'}
                            {selectedReconciliation
                                ? ` · selected period ${selectedReconciliation.statement_start_date} → ${selectedReconciliation.statement_end_date}`
                                : ''}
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
                                : eligibility.action === 'retry'
                                  ? 'Retry statement commit'
                                  : 'Commit statement line'}
                        </button>
                    </div>
                    {!reconciliationId && (
                        <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                            Choose a target reconciliation to enable the explicit commit action.
                            {eligibleReconciliations.length === 0 && !reconciliationsLoading ? (
                                <>
                                    {' '}
                                    <Link
                                        href={workspacePath(slug, '/reconciliations')}
                                        className="font-semibold text-[#1f7a6f] underline underline-offset-2 dark:text-emerald-300"
                                    >
                                        Open reconciliations
                                    </Link>{' '}
                                    to start one in the appropriate workflow.
                                </>
                            ) : null}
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
                    <p className="font-semibold">Commit request rejected{replayConflict ? ': replay conflict' : ''}</p>
                    <p className="mt-1">{commitError}</p>
                    {replayConflict && (
                        <p className="mt-2 text-xs leading-relaxed">
                            Exact replay is read-only recognition only when the stored row, statement line, extraction
                            provenance, and target reconciliation still match. Refresh the row and use the linked
                            reconciliation rather than forcing another write.
                        </p>
                    )}
                </div>
            )}

            <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                <Field label="Statement line link" mono>
                    {item.committed_statement_line_id ?? 'No statement line link recorded'}
                </Field>
                <Field label="Reconciliation link">
                    {item.committed_reconciliation_id ? (
                        <ReconciliationLink slug={slug} reconciliationId={item.committed_reconciliation_id} />
                    ) : (
                        'No reconciliation link recorded'
                    )}
                </Field>
                <Field label="Commit source">{item.commit_source ?? <EmptyValue />}</Field>
                <Field label="Commit failure">
                    {item.commit_failure_reason ? (
                        <span className="wrap-anywhere">{item.commit_failure_reason}</span>
                    ) : (
                        'No failure recorded'
                    )}
                </Field>
                <Field label="Commit applied">
                    {item.commit_applied_at ? formatDateTime(item.commit_applied_at) : <EmptyValue />}
                </Field>
                <Field label="Compatibility mode">
                    {compatibility ? stateLabel(compatibility.mode) : <EmptyValue />}
                </Field>
                <Field label="Journal link" mono>
                    {item.committed_journal_id ?? 'No journal link recorded'}
                </Field>
                <Field label="Extraction provenance" mono>
                    {item.extraction_id ?? 'No extraction link recorded'}
                </Field>
                <Field label="Deterministic external identity" mono>
                    {item.external_line_id ?? <EmptyValue />}
                </Field>
            </dl>
        </div>
    );
}
