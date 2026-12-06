import { CheckCircle2, EyeOff, Link2, RotateCcw, Unlink } from 'lucide-react';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import type { ReconciliationMatchItem, StatementLineItem } from '@/types/books';

interface StatementLinesListProps {
    lines: StatementLineItem[];
    matches: ReconciliationMatchItem[];
    currency: string;
    totalCount?: number;
    matchedCount?: number;
    selectedStatementId: string | null;
    hoveredStatementLineId?: string | null;
    hoveredMatchId: string | null;
    readOnly: boolean;
    onSelect: (statementLineId: string) => void;
    onHoverStatementLine?: (statementLineId: string | null) => void;
    onHoverMatch: (matchId: string | null) => void;
    onUnmatch: (matchId: string) => void;
    onToggleIgnore?: (statementLineId: string, ignored: boolean) => void;
}

export function StatementLinesList({
    lines,
    matches,
    currency,
    totalCount,
    matchedCount,
    selectedStatementId,
    hoveredStatementLineId = null,
    hoveredMatchId,
    readOnly,
    onSelect,
    onHoverStatementLine,
    onHoverMatch,
    onUnmatch,
    onToggleIgnore,
}: StatementLinesListProps) {
    const minor = getCurrencyMeta(currency).minorUnits;
    const matchByStatementId = new Map<string, ReconciliationMatchItem>();
    for (const m of matches) {
        matchByStatementId.set(m.statement_line_id, m);
    }
    const denominator = totalCount ?? lines.length;
    const numerator = matchedCount ?? matchByStatementId.size;

    return (
        <div className="flex flex-col overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
            <div className="flex items-center justify-between border-b border-slate-200 bg-slate-50 px-4 py-2.5 dark:border-slate-700 dark:bg-slate-800">
                <span className="text-xs font-bold tracking-wider text-slate-600 uppercase dark:text-slate-300">
                    Bank Statement Lines
                </span>
                <span className="tabular-figures text-xs text-slate-500 dark:text-slate-400">
                    {numerator} / {denominator} matched
                </span>
            </div>

            {lines.length === 0 ? (
                <div className="px-4 py-10 text-center text-xs text-slate-500 dark:text-slate-400">
                    {denominator > 0
                        ? 'No statement lines match the current filter.'
                        : 'No statement lines imported yet. Upload a CSV bank statement to begin matching.'}
                </div>
            ) : (
                <div className="divide-y divide-slate-100 dark:divide-slate-700/60">
                    {lines.map((line) => {
                        const match = matchByStatementId.get(line.id);
                        const isIgnored = line.status === 'ignored';
                        const isSelected = !isIgnored && selectedStatementId === line.id;
                        const isHighlighted =
                            hoveredStatementLineId === line.id || Boolean(match && hoveredMatchId === match.id);
                        const isPositive = safeMoneyToMinorUnits(line.amount, minor) >= 0n;

                        return (
                            <div
                                key={line.id}
                                data-statement-line-id={line.id}
                                onMouseEnter={() => {
                                    onHoverStatementLine?.(line.id);
                                    if (match) onHoverMatch(match.id);
                                }}
                                onMouseLeave={() => {
                                    onHoverStatementLine?.(null);
                                    if (match) onHoverMatch(null);
                                }}
                                onClick={() => !readOnly && !match && !isIgnored && onSelect(line.id)}
                                className={`flex items-center justify-between gap-3 px-4 py-3 text-sm transition-colors ${
                                    isIgnored
                                        ? 'bg-slate-50/70 opacity-60 dark:bg-slate-900/30'
                                        : isHighlighted
                                          ? 'bg-emerald-50 ring-1 ring-emerald-400 dark:bg-emerald-950/40'
                                          : isSelected
                                            ? 'bg-[var(--color-app-header-teal)]/10 ring-1 ring-[var(--color-app-header-teal)]'
                                            : match
                                              ? 'bg-emerald-50/40 dark:bg-emerald-950/15'
                                              : !readOnly
                                                ? 'cursor-pointer hover:bg-slate-50 dark:hover:bg-slate-700/30'
                                                : ''
                                }`}
                            >
                                <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-2">
                                        <span className="tabular-figures font-mono text-xs text-slate-500 dark:text-slate-400">
                                            {line.transaction_date}
                                        </span>
                                        {isIgnored ? (
                                            <span className="inline-flex items-center rounded-full bg-slate-200 px-2 py-0.5 text-[10px] font-semibold text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                                                Ignored
                                            </span>
                                        ) : match ? (
                                            <span className="inline-flex items-center gap-1 rounded-full bg-emerald-100 px-2 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300">
                                                <CheckCircle2 className="h-3 w-3" />
                                                Matched
                                            </span>
                                        ) : isSelected ? (
                                            <span className="inline-flex items-center gap-1 rounded-full bg-[var(--color-app-header-teal)]/15 px-2 py-0.5 text-[10px] font-semibold text-[var(--color-app-header-teal)]">
                                                <Link2 className="h-3 w-3" />
                                                Pick ledger line →
                                            </span>
                                        ) : null}
                                    </div>
                                    <div className="mt-0.5 truncate font-medium text-slate-900 dark:text-slate-100">
                                        {line.description}
                                    </div>
                                    {line.reference && (
                                        <div className="break-all font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                            Ref: {line.reference}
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
                                        {formatMoney(line.amount, currency)}
                                    </span>
                                    {match && !readOnly && (
                                        <button
                                            type="button"
                                            title="Unmatch"
                                            aria-label="Unmatch statement line"
                                            onClick={(e) => {
                                                e.stopPropagation();
                                                onUnmatch(match.id);
                                            }}
                                            className="cursor-pointer rounded-md p-1 text-slate-400 hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/30"
                                        >
                                            <Unlink className="h-3.5 w-3.5" />
                                        </button>
                                    )}
                                    {!readOnly && onToggleIgnore && (
                                        <button
                                            type="button"
                                            title={isIgnored ? 'Restore statement line' : 'Ignore statement line'}
                                            aria-label={isIgnored ? 'Restore statement line' : 'Ignore statement line'}
                                            onClick={(e) => {
                                                e.stopPropagation();
                                                onToggleIgnore(line.id, !isIgnored);
                                            }}
                                            className="cursor-pointer rounded-md p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                                        >
                                            {isIgnored ? (
                                                <RotateCcw className="h-3.5 w-3.5" />
                                            ) : (
                                                <EyeOff className="h-3.5 w-3.5" />
                                            )}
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
