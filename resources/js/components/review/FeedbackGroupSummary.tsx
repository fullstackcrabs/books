import { Link } from '@inertiajs/react';
import { Loader2, Vote } from 'lucide-react';
import { useEffect, useState } from 'react';
import { fetchWorkspaceJson } from '@/components/review/api';
import { feedbackValueLabel } from '@/components/review/ruleFeedback';
import { EmptyValue, ErrorPanel, shortHash } from '@/components/review/ingestionUi';
import type { FinancialAccountOption, RuleFeedbackGroupResponse, RuleFeedbackValue } from '@/types/books';
import { workspacePath } from '@/types/books';

export interface FeedbackValueLabelers {
    account?: (id: string) => string;
    party?: (id: string) => string;
}

function valueList(values: RuleFeedbackValue[], labelers: FeedbackValueLabelers): string {
    return values.map((value) => feedbackValueLabel(value, labelers)).join(' · ');
}

export function FeedbackGroupSummary({
    slug,
    groupKey,
    refreshNonce = 0,
    labelers = {},
    financialAccounts = [],
    compact = false,
}: {
    slug: string;
    groupKey: string | null | undefined;
    refreshNonce?: number;
    labelers?: FeedbackValueLabelers;
    financialAccounts?: FinancialAccountOption[];
    compact?: boolean;
}) {
    const [group, setGroup] = useState<RuleFeedbackGroupResponse | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [loading, setLoading] = useState(false);

    useEffect(() => {
        if (!slug || !groupKey) {
            setGroup(null);
            setError(null);
            return;
        }
        let cancelled = false;
        setLoading(true);
        setError(null);
        fetchWorkspaceJson<RuleFeedbackGroupResponse>(slug, `/rule-feedback-groups/${encodeURIComponent(groupKey)}`)
            .then((response) => {
                if (!cancelled) setGroup(response);
            })
            .catch((err) => {
                if (!cancelled) {
                    setGroup(null);
                    setError(err instanceof Error ? err.message : String(err));
                }
            })
            .finally(() => {
                if (!cancelled) setLoading(false);
            });
        return () => {
            cancelled = true;
        };
    }, [slug, groupKey, refreshNonce]);

    if (!groupKey) return null;
    if (loading && !group) {
        return (
            <div className="flex items-center gap-2 rounded-lg bg-slate-50 px-3 py-2 text-xs text-slate-600 dark:bg-slate-950/50 dark:text-slate-300">
                <Loader2 className="h-3.5 w-3.5 animate-spin" /> Loading feedback consensus…
            </div>
        );
    }
    if (error) return <ErrorPanel title="Feedback consensus unavailable" message={error} />;
    if (!group) return null;

    const conflict = group.conflict_values.length > 1;
    const candidate = group.candidate_links[0];
    const positiveWidth = Math.min(100, Math.round((group.positive_item_count / Math.max(1, group.threshold)) * 100));
    const itemById = new Map(group.item_references.map((item) => [item.id, item]));
    const financialAccountCount = financialAccounts.length;
    return (
        <section
            aria-label="Feedback consensus"
            className={`rounded-xl border px-3 py-3 ${
                conflict
                    ? 'border-amber-200 bg-amber-50 dark:border-amber-900/70 dark:bg-amber-950/30'
                    : 'border-slate-200 bg-slate-50 dark:border-slate-800 dark:bg-slate-950/40'
            }`}
        >
            <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                    <h4 className="flex items-center gap-1.5 text-sm font-bold text-slate-900 dark:text-slate-100">
                        <Vote className="h-4 w-4 text-[#2a9d8f]" /> Feedback consensus
                    </h4>
                    <p className="mt-0.5 text-xs text-slate-600 dark:text-slate-400">
                        Group <span className="font-mono">{shortHash(group.feedback_group_key, 14)}</span> · latest
                        feedback per row
                    </p>
                </div>
                <span className="rounded-md border border-slate-300 bg-white px-2 py-0.5 text-xs font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200">
                    {group.positive_item_count}/{group.threshold} positive rows
                </span>
            </div>
            <div className="mt-2 h-2 overflow-hidden rounded-full bg-slate-200 dark:bg-slate-800" aria-hidden="true">
                <div className="h-full rounded-full bg-[#2a9d8f]" style={{ width: `${positiveWidth}%` }} />
            </div>
            <dl className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
                <div>
                    <dt className="text-[10px] font-semibold uppercase text-slate-500 dark:text-slate-400">
                        Consensus
                    </dt>
                    <dd className="mt-0.5 text-sm text-slate-900 dark:text-slate-100">
                        {group.consensus_value ? feedbackValueLabel(group.consensus_value, labelers) : <EmptyValue />}
                    </dd>
                </div>
                <div>
                    <dt className="text-[10px] font-semibold uppercase text-slate-500 dark:text-slate-400">
                        Conflicts
                    </dt>
                    <dd className="mt-0.5 text-sm text-slate-900 dark:text-slate-100">
                        {conflict ? valueList(group.conflict_values, labelers) : 'No conflicting positive values'}
                    </dd>
                </div>
                <div>
                    <dt className="text-[10px] font-semibold uppercase text-slate-500 dark:text-slate-400">
                        Negative rows
                    </dt>
                    <dd className="mt-0.5 text-sm text-slate-900 dark:text-slate-100">{group.negative_item_count}</dd>
                </div>
                <div>
                    <dt className="text-[10px] font-semibold uppercase text-slate-500 dark:text-slate-400">
                        Candidate
                    </dt>
                    <dd className="mt-0.5 text-sm text-slate-900 dark:text-slate-100">
                        {candidate ? (
                            <Link
                                href={workspacePath(slug, `/rules?rule=${encodeURIComponent(candidate.rule_id)}`)}
                                className="font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:outline-none focus:ring-2 focus:ring-[#2a9d8f] dark:text-emerald-300"
                            >
                                {candidate.status} v{candidate.version_number} ·{' '}
                                {shortHash(candidate.canonical_sha256, 10)}
                            </Link>
                        ) : (
                            'No candidate linked'
                        )}
                    </dd>
                </div>
            </dl>
            {!compact && (
                <div className="mt-3 space-y-1.5">
                    {group.latest_states.slice(0, 6).map((state) => {
                        const item = itemById.get(state.ingestion_item_id);
                        return (
                            <p key={state.feedback_event_id} className="text-xs text-slate-600 dark:text-slate-400">
                                <Link
                                    href={workspacePath(
                                        slug,
                                        `/review/transactions?item=${encodeURIComponent(state.ingestion_item_id)}`,
                                    )}
                                    className="font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:outline-none focus:ring-2 focus:ring-[#2a9d8f] dark:text-emerald-300"
                                >
                                    Row {item?.row_index ?? '?'} · item {shortHash(state.ingestion_item_id, 6)}
                                </Link>{' '}
                                · {item?.description ?? 'description unavailable'} ·{' '}
                                <span className="font-semibold">{state.polarity}</span> ·{' '}
                                {state.polarity === 'negative'
                                    ? 'negative evidence recorded; no row assignment changed'
                                    : feedbackValueLabel(state.new_value, labelers)}
                            </p>
                        );
                    })}
                    {group.latest_states.length > 6 && (
                        <p className="text-xs text-slate-500 dark:text-slate-400">
                            Latest-state list is bounded; {group.latest_states.length - 6} more rows are not shown here.
                        </p>
                    )}
                </div>
            )}
            <p className="mt-3 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                {group.candidate_provenance_note}
                {financialAccountCount > 0
                    ? ' Source account names are resolved where feedback rows disclose account scope.'
                    : ''}
            </p>
        </section>
    );
}
