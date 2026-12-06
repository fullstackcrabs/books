import { Link } from '@inertiajs/react';
import { CheckCircle2, Link2, Unlink } from 'lucide-react';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import { workspacePath, type ReconciliationLedgerLine, type ReconciliationMatchItem } from '@/types/books';

interface LedgerTransactionsListProps {
    slug: string;
    lines: ReconciliationLedgerLine[];
    matches: ReconciliationMatchItem[];
    currency: string;
    totalCount?: number;
    selectedStatementId: string | null;
    reconcileTargetLedgerId?: string | null;
    hoveredMatchId: string | null;
    readOnly: boolean;
    onMatchWithSelected: (journalLineId: string) => void;
    onSelectLedgerForReconcile?: (journalLineId: string | null) => void;
    onHoverMatch: (matchId: string | null) => void;
    onUnmatch: (matchId: string) => void;
}

export function LedgerTransactionsList({
    slug,
    lines,
    matches,
    currency,
    totalCount,
    selectedStatementId,
    reconcileTargetLedgerId = null,
    hoveredMatchId,
    readOnly,
    onMatchWithSelected,
    onSelectLedgerForReconcile,
    onHoverMatch,
    onUnmatch,
}: LedgerTransactionsListProps) {
    const minor = getCurrencyMeta(currency).minorUnits;
    const matchByLedgerId = new Map<string, ReconciliationMatchItem>();
    for (const m of matches) {
        matchByLedgerId.set(m.journal_line_id, m);
    }
    const denominator = totalCount ?? lines.length;

    return (
        <div className="flex flex-col overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
            <div className="flex items-center justify-between border-b border-slate-200 bg-slate-50 px-4 py-2.5 dark:border-slate-700 dark:bg-slate-800">
                <span className="text-xs font-bold tracking-wider text-slate-600 uppercase dark:text-slate-300">
                    Journal Entries
                </span>
                <span className="tabular-figures text-xs text-slate-500 dark:text-slate-400">
                    {matchByLedgerId.size} / {denominator} matched
                </span>
            </div>

            {lines.length === 0 ? (
                <div className="px-4 py-10 text-center text-xs text-slate-500 dark:text-slate-400">
                    {denominator > 0
                        ? 'No journal entries match the current filter.'
                        : 'No posted ledger lines found for this account in the selected statement window.'}
                </div>
            ) : (
                <div className="divide-y divide-slate-100 dark:divide-slate-700/60">
                    {lines.map((line) => {
                        const match = matchByLedgerId.get(line.journal_line_id);
                        const isHighlighted = Boolean(match && hoveredMatchId === match.id);
                        const isPositive = safeMoneyToMinorUnits(line.signed_amount, minor) >= 0n;
                        const canClickToPair = !readOnly && !match && Boolean(selectedStatementId);
                        const isReconcileTarget =
                            !readOnly && !match && reconcileTargetLedgerId === line.journal_line_id;
                        const canStartReconcile =
                            !readOnly && !match && !selectedStatementId && Boolean(onSelectLedgerForReconcile);

                        return (
                            <div
                                key={line.journal_line_id}
                                data-journal-line-id={line.journal_line_id}
                                onMouseEnter={() => match && onHoverMatch(match.id)}
                                onMouseLeave={() => match && onHoverMatch(null)}
                                onClick={() => {
                                    if (canClickToPair) {
                                        onMatchWithSelected(line.journal_line_id);
                                    } else if (canStartReconcile && onSelectLedgerForReconcile) {
                                        onSelectLedgerForReconcile(isReconcileTarget ? null : line.journal_line_id);
                                    }
                                }}
                                className={`flex items-center justify-between gap-3 px-4 py-3 text-sm transition-colors ${
                                    isHighlighted
                                        ? 'bg-emerald-50 ring-1 ring-emerald-400 dark:bg-emerald-950/40'
                                        : isReconcileTarget
                                          ? 'cursor-pointer bg-cyan-50 ring-1 ring-cyan-400 dark:bg-cyan-950/40'
                                          : match
                                            ? 'bg-emerald-50/40 dark:bg-emerald-950/15'
                                            : canClickToPair
                                              ? 'cursor-pointer hover:bg-[var(--color-app-header-teal)]/10'
                                              : canStartReconcile
                                                ? 'cursor-pointer hover:bg-cyan-50/50 dark:hover:bg-cyan-950/20'
                                                : ''
                                }`}
                            >
                                <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-2">
                                        <span className="tabular-figures font-mono text-xs text-slate-500 dark:text-slate-400">
                                            {line.entry_date}
                                        </span>
                                        <Link
                                            href={workspacePath(slug, `/transactions/${line.journal_id}`)}
                                            onClick={(e) => e.stopPropagation()}
                                            className="font-mono text-xs font-semibold text-[var(--color-app-header-teal)] hover:underline dark:text-teal-300"
                                        >
                                            {line.entry_number}
                                        </Link>
                                        {match ? (
                                            <span className="inline-flex items-center gap-1 rounded-full bg-emerald-100 px-2 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300">
                                                <CheckCircle2 className="h-3 w-3" />
                                                Cleared
                                            </span>
                                        ) : isReconcileTarget ? (
                                            <span className="inline-flex items-center gap-1 rounded-full bg-cyan-100 px-2 py-0.5 text-[10px] font-semibold text-cyan-800 dark:bg-cyan-900/50 dark:text-cyan-200">
                                                <Link2 className="h-3 w-3" />
                                                Pick statement box
                                            </span>
                                        ) : canClickToPair ? (
                                            <span className="inline-flex items-center gap-1 rounded-full bg-sky-100 px-2 py-0.5 text-[10px] font-semibold text-sky-700 dark:bg-sky-900/40 dark:text-sky-300">
                                                <Link2 className="h-3 w-3" />
                                                Click to match
                                            </span>
                                        ) : null}
                                    </div>
                                    <div className="mt-0.5 truncate font-medium text-slate-900 dark:text-slate-100">
                                        {line.description}
                                    </div>
                                    {(line.party_name || line.reference) && (
                                        <div className="flex items-center gap-2 text-[11px] text-slate-500 dark:text-slate-400">
                                            {line.party_name && <span>{line.party_name}</span>}
                                            {line.reference && (
                                                <span className="break-all font-mono">Ref: {line.reference}</span>
                                            )}
                                        </div>
                                    )}
                                </div>

                                <div className="flex shrink-0 items-center gap-2">
                                    <span
                                        className={`tabular-figures font-mono text-sm font-semibold ${
                                            isPositive
                                                ? 'text-emerald-700 dark:text-emerald-400'
                                                : 'text-slate-900 dark:text-slate-100'
                                        }`}
                                    >
                                        {formatMoney(line.signed_amount, currency)}
                                    </span>
                                    {match && !readOnly && (
                                        <button
                                            type="button"
                                            title="Unmatch"
                                            aria-label="Unmatch ledger line"
                                            onClick={(e) => {
                                                e.stopPropagation();
                                                onUnmatch(match.id);
                                            }}
                                            className="cursor-pointer rounded-md p-1 text-slate-400 hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/30"
                                        >
                                            <Unlink className="h-3.5 w-3.5" />
                                        </button>
                                    )}
                                </div>
                            </div>
                        );
                    })}
                </div>
            )}
        </div>
    );
}
