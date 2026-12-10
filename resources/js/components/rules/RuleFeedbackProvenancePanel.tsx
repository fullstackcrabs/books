import { Link } from '@inertiajs/react';
import { Fingerprint, History } from 'lucide-react';
import { useMemo } from 'react';
import { FeedbackGroupSummary } from '@/components/review/FeedbackGroupSummary';
import { EmptyValue, Field, formatDateTime, shortHash, stateLabel } from '@/components/review/ingestionUi';
import { feedbackValueLabel } from '@/components/review/ruleFeedback';
import type { RuleFeedbackProvenance, RuleIndexResponse } from '@/components/rules/types';
import { workspacePath } from '@/types/books';

function objectValue(value: unknown): Record<string, unknown> | null {
    return value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

export function feedbackGroupKeyFromProvenanceSummary(value: unknown): string | null {
    const provenance = objectValue(value);
    return typeof provenance?.feedback_group_key === 'string' ? provenance.feedback_group_key : null;
}

export function RuleFeedbackProvenancePanel({
    slug,
    rows,
    provenanceSummary,
    accounts,
    parties,
    financialAccounts,
}: {
    slug: string;
    rows: RuleFeedbackProvenance[];
    provenanceSummary: unknown;
    accounts: RuleIndexResponse['accounts'];
    parties: RuleIndexResponse['parties'];
    financialAccounts: RuleIndexResponse['financial_accounts'];
}) {
    const grouped = useMemo(() => {
        const map = new Map<string, RuleFeedbackProvenance[]>();
        for (const row of rows) {
            const existing = map.get(row.rule_version_id) ?? [];
            existing.push(row);
            map.set(row.rule_version_id, existing);
        }
        return [...map.entries()].sort(
            ([, left], [, right]) => (left[0]?.rule_version_number ?? 0) - (right[0]?.rule_version_number ?? 0),
        );
    }, [rows]);
    const labels = useMemo(
        () => ({
            account: (id: string) => {
                const account = accounts.find((candidate) => candidate.id === id);
                return account ? `${account.account_number} ${account.name}` : id;
            },
            party: (id: string) => parties.find((candidate) => candidate.id === id)?.name ?? id,
        }),
        [accounts, parties],
    );
    const groupKey = feedbackGroupKeyFromProvenanceSummary(provenanceSummary);
    const financialAccountLabel = (id: string | null) => {
        if (!id) return 'unassigned account scope';
        const account = financialAccounts.find((candidate) => candidate.id === id);
        return account ? `${account.name} · ${account.currency_code}` : id;
    };

    if (rows.length === 0) {
        return (
            <div className="rounded-xl border border-dashed border-slate-300 px-4 py-6 text-center dark:border-slate-700">
                <History className="mx-auto h-7 w-7 text-slate-300 dark:text-slate-600" />
                <p className="mt-2 text-sm font-semibold text-slate-800 dark:text-slate-100">
                    No correction-feedback provenance
                </p>
                <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                    This rule was not created from the immutable correction-feedback chain, or no feedback links were
                    disclosed.
                </p>
            </div>
        );
    }

    return (
        <div className="space-y-4">
            <div className="rounded-lg border border-sky-200 bg-sky-50 px-3 py-2 text-sm text-sky-950 dark:border-sky-900/70 dark:bg-sky-950/35 dark:text-sky-100">
                Feedback provenance is the immutable positive-correction evidence chain used when the candidate was
                created. Later versions can inherit those links without rewriting history; the live aggregation below is
                separate.
            </div>
            {grouped.map(([versionId, versionRows]) => (
                <section
                    key={versionId}
                    className="rounded-xl border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/40"
                >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                        <h4 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-slate-100">
                            <Fingerprint className="h-4 w-4 text-[#2a9d8f]" /> Version{' '}
                            {versionRows[0]?.rule_version_number} evidence chain
                        </h4>
                        <span className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                            {shortHash(versionRows[0]?.rule_canonical_sha256, 18)}
                        </span>
                    </div>
                    <div className="mt-3 space-y-2">
                        {versionRows.map((row) => (
                            <article
                                key={`${row.feedback_event_id}-${row.rule_version_id}`}
                                className="rounded-lg bg-white p-3 dark:bg-slate-900"
                            >
                                <div className="flex flex-wrap items-center gap-2">
                                    <span className="rounded-md border border-emerald-200 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-bold text-emerald-700 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-300">
                                        {row.polarity}
                                    </span>
                                    <p className="text-sm font-bold text-slate-900 dark:text-slate-100">
                                        {stateLabel(row.action_family)} · source row {row.row_index} · item{' '}
                                        {shortHash(row.ingestion_item_id, 6)}
                                    </p>
                                    <time className="text-xs text-slate-500 dark:text-slate-400">
                                        {formatDateTime(row.created_at)}
                                    </time>
                                </div>
                                <dl className="mt-3 grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
                                    <Field label="Before">{feedbackValueLabel(row.prior_value, labels)}</Field>
                                    <Field label="Corrected to">{feedbackValueLabel(row.new_value, labels)}</Field>
                                    <Field label="Financial-account scope">
                                        {financialAccountLabel(row.financial_account_id)}
                                    </Field>
                                    <Field label="Prior source">{stateLabel(row.prior_source_type)}</Field>
                                    <Field label="Pattern">{row.pattern_description_normalized}</Field>
                                    <Field label="Direction / currency">
                                        {stateLabel(row.direction)} · {row.currency_code}
                                    </Field>
                                    <Field label="Actor">
                                        {row.actor_type}
                                        {row.actor_user_id ? ` · user ${row.actor_user_id}` : ''}
                                    </Field>
                                    <Field label="Extraction evidence">
                                        {row.extraction_id ? (
                                            <>
                                                extraction {shortHash(row.extraction_id, 8)}
                                                {row.page !== null ? ` · page ${row.page + 1}` : ''}
                                                {row.bbox ? ' · bbox present' : ' · bbox unavailable'}
                                            </>
                                        ) : (
                                            <EmptyValue />
                                        )}
                                    </Field>
                                </dl>
                                {row.reason && (
                                    <p className="mt-2 text-xs wrap-anywhere text-slate-600 dark:text-slate-300">
                                        Reason: {row.reason}
                                    </p>
                                )}
                                <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
                                    <Link
                                        href={workspacePath(
                                            slug,
                                            `/review/transactions?item=${encodeURIComponent(row.ingestion_item_id)}`,
                                        )}
                                        className="font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:outline-none focus:ring-2 focus:ring-[#2a9d8f] dark:text-emerald-300"
                                    >
                                        Open source row
                                    </Link>
                                    <span>
                                        event {shortHash(row.feedback_event_id, 8)} · sequence {row.feedback_sequence} ·
                                        position {row.position}
                                    </span>
                                </div>
                            </article>
                        ))}
                    </div>
                </section>
            ))}
            <FeedbackGroupSummary
                slug={slug}
                groupKey={groupKey}
                labelers={labels}
                financialAccounts={financialAccounts}
            />
        </div>
    );
}
