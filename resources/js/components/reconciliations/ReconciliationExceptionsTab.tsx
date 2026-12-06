import { AlertTriangle, CalendarClock, Copy, EyeOff, FilePlus2, Link2, ShieldCheck } from 'lucide-react';
import { formatMoney } from '@/lib/money';
import type { ReconciliationException, StatementLineItem, SuggestedTransactionPrefill } from '@/types/books';

interface ReconciliationExceptionsTabProps {
    exceptions: ReconciliationException[];
    statementLineById: Map<string, StatementLineItem>;
    currency: string;
    readOnly: boolean;
    isBusy: boolean;
    onInspectLine: (statementLineId: string, journalLineId?: string | null) => void;
    onHoverLine: (statementLineId: string | null) => void;
    onCreateFromException: (prefill: SuggestedTransactionPrefill | null, statementLine?: StatementLineItem) => void;
    onDismissException: (statementLineId: string) => void;
}

const KIND_META: Record<
    ReconciliationException['kind'],
    { label: string; badgeClass: string; Icon: typeof AlertTriangle }
> = {
    possible_duplicate: {
        label: 'Possible duplicate',
        badgeClass:
            'bg-rose-50 text-rose-700 ring-rose-200 dark:bg-rose-950/50 dark:text-rose-300 dark:ring-rose-800/60',
        Icon: Copy,
    },
    date_mismatch: {
        label: 'Date mismatch',
        badgeClass:
            'bg-amber-50 text-amber-800 ring-amber-200 dark:bg-amber-950/50 dark:text-amber-300 dark:ring-amber-800/60',
        Icon: CalendarClock,
    },
    missing_in_books: {
        label: 'Missing in books',
        badgeClass: 'bg-sky-50 text-sky-700 ring-sky-200 dark:bg-sky-950/50 dark:text-sky-300 dark:ring-sky-800/60',
        Icon: AlertTriangle,
    },
};

export default function ReconciliationExceptionsTab({
    exceptions,
    statementLineById,
    currency,
    readOnly,
    isBusy,
    onInspectLine,
    onHoverLine,
    onCreateFromException,
    onDismissException,
}: ReconciliationExceptionsTabProps) {
    if (exceptions.length === 0) {
        return (
            <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-emerald-200 bg-emerald-50/40 px-4 py-7 text-center dark:border-emerald-900/60 dark:bg-emerald-950/20">
                <ShieldCheck className="h-6 w-6 text-emerald-600 dark:text-emerald-400" />
                <p className="mt-2 text-xs font-semibold text-slate-800 dark:text-slate-100">No open exceptions</p>
                <p className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">
                    No missing entries, duplicates, or date mismatches detected.
                </p>
            </div>
        );
    }

    return (
        <div className="space-y-2.5" data-recon-exceptions-list>
            {exceptions.map((ex) => {
                const meta = KIND_META[ex.kind];
                const Icon = meta.Icon;
                const stmt = statementLineById.get(ex.statement_line_id);
                return (
                    <div
                        key={ex.id}
                        data-recon-exception-id={ex.id}
                        data-recon-exception-kind={ex.kind}
                        onMouseEnter={() => onHoverLine(ex.statement_line_id)}
                        onMouseLeave={() => onHoverLine(null)}
                        className="rounded-xl border border-slate-200 bg-white p-2.5 shadow-2xs transition-colors hover:border-slate-300 dark:border-slate-700 dark:bg-slate-800/60 dark:hover:border-slate-600"
                    >
                        <div className="flex items-start justify-between gap-2">
                            <span
                                className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] font-semibold ring-1 ${meta.badgeClass}`}
                            >
                                <Icon className="h-2.5 w-2.5 shrink-0" />
                                {meta.label}
                            </span>
                            {stmt && (
                                <span className="tabular-figures shrink-0 font-mono text-[11px] font-bold text-slate-800 dark:text-slate-100">
                                    {formatMoney(stmt.amount, currency)}
                                </span>
                            )}
                        </div>

                        <button
                            type="button"
                            onClick={() => onInspectLine(ex.statement_line_id, ex.journal_line_id)}
                            className="mt-1.5 block w-full cursor-pointer text-left"
                        >
                            <p className="truncate text-xs font-semibold text-slate-900 hover:text-[#1E7E5F] dark:text-slate-100 dark:hover:text-emerald-300">
                                {stmt ? stmt.description : ex.title}
                            </p>
                            {stmt && (
                                <p className="mt-0.5 font-mono text-[10px] text-slate-500 dark:text-slate-400">
                                    {stmt.transaction_date}
                                    {stmt.reference ? ` · ${stmt.reference}` : ''}
                                </p>
                            )}
                            <p className="mt-1 text-[11px] leading-snug text-slate-600 dark:text-slate-300">
                                {ex.detail}
                            </p>
                        </button>

                        {!readOnly && (
                            <div className="mt-2.5 flex flex-wrap items-center gap-1.5 border-t border-slate-100 pt-2 dark:border-slate-700/70">
                                {ex.kind === 'missing_in_books' && (
                                    <button
                                        type="button"
                                        disabled={isBusy}
                                        onClick={() => onCreateFromException(ex.suggested_transaction, stmt)}
                                        className="inline-flex cursor-pointer items-center gap-1 rounded-md bg-[#1E7E5F] px-2 py-1 text-[11px] font-semibold text-white hover:bg-[#196b50] disabled:opacity-50"
                                    >
                                        <FilePlus2 className="h-3 w-3 shrink-0" />
                                        Create
                                    </button>
                                )}
                                {ex.kind === 'date_mismatch' && (
                                    <button
                                        type="button"
                                        disabled={isBusy}
                                        onClick={() => onInspectLine(ex.statement_line_id, ex.journal_line_id)}
                                        className="inline-flex cursor-pointer items-center gap-1 rounded-md bg-[#1E7E5F] px-2 py-1 text-[11px] font-semibold text-white hover:bg-[#196b50] disabled:opacity-50"
                                    >
                                        <Link2 className="h-3 w-3 shrink-0" />
                                        Review match
                                    </button>
                                )}
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={() => onDismissException(ex.statement_line_id)}
                                    className="inline-flex cursor-pointer items-center gap-1 rounded-md border border-slate-200 bg-white px-2 py-1 text-[11px] font-medium text-slate-600 hover:bg-slate-50 hover:text-slate-900 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
                                >
                                    <EyeOff className="h-3 w-3 shrink-0" />
                                    Dismiss
                                </button>
                            </div>
                        )}
                    </div>
                );
            })}
        </div>
    );
}
