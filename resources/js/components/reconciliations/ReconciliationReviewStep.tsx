import {
    AlertCircle,
    ArrowRight,
    Check,
    CheckCircle2,
    ChevronRight,
    Circle,
    Lock,
    MoreHorizontal,
    Plus,
    RotateCcw,
    Scale,
} from 'lucide-react';
import { useState } from 'react';
import { formatMoney } from '@/lib/money';
import type { ReconciliationCommentItem, ReconciliationDetail, StatementLineItem } from '@/types/books';
import type { ReconComputedSummary } from './helpers';
import { ReconciliationActivityTab, ReconciliationNotesTab } from './ReconciliationNotesActivityTabs';

interface ReconciliationReviewStepProps {
    reconciliation: ReconciliationDetail;
    currency: string;
    summary: ReconComputedSummary;
    pageCount: number;
    pageByLineId: Map<string, number>;
    unmatchedStatementLines: StatementLineItem[];
    ignoredStatementLines: StatementLineItem[];
    matchedCount: number;
    totalCount: number;
    readOnly: boolean;
    allowReopen: boolean;
    allowComment: boolean;
    canDeleteAnyComment: boolean;
    currentUserId: string | number | null;
    comments: ReconciliationCommentItem[];
    isBusy: boolean;
    onGoToStatement: () => void;
    onGoToMatching: (statementLineId?: string) => void;
    onOpenFinalizeModal: () => void;
    onOpenReopenModal: () => void;
    onOpenReconfigureModal: () => void;
    onFocusStatementLine: (lineId: string) => void;
    onHoverStatementLine: (lineId: string | null) => void;
    onAddComment?: (body: string, statementLineId: string | null) => Promise<boolean>;
    onDeleteComment?: (commentId: string) => Promise<void>;
}

type ReviewSidebarTab = 'summary' | 'notes' | 'activity';

export default function ReconciliationReviewStep({
    reconciliation,
    currency,
    summary,
    pageCount,
    pageByLineId,
    unmatchedStatementLines,
    ignoredStatementLines,
    matchedCount,
    totalCount,
    readOnly,
    allowReopen,
    allowComment,
    canDeleteAnyComment,
    currentUserId,
    comments,
    isBusy,
    onGoToStatement,
    onGoToMatching,
    onOpenFinalizeModal,
    onOpenReopenModal,
    onOpenReconfigureModal,
    onFocusStatementLine,
    onHoverStatementLine,
    onAddComment,
    onDeleteComment,
}: ReconciliationReviewStepProps) {
    const [tab, setTab] = useState<ReviewSidebarTab>('summary');
    const isCompleted = reconciliation.status === 'completed';
    const allLinesResolved = unmatchedStatementLines.length === 0;
    const isReadyToFinalize = !isCompleted && summary.isBalanced;

    return (
        <div
            data-recon-review-step
            className="grid grid-cols-1 overflow-hidden rounded-xl border border-slate-200/90 bg-white shadow-2xs xl:grid-cols-[minmax(0,1fr)_300px] 2xl:grid-cols-[minmax(0,1fr)_340px] dark:border-slate-800 dark:bg-slate-900"
        >
            {/* Left: Reconciliation review */}
            <section className="flex min-w-0 flex-col border-b border-slate-200 xl:border-r xl:border-b-0 dark:border-slate-800">
                {/* Header */}
                <div className="flex items-center justify-between gap-2 border-b border-slate-200 px-5 py-3 dark:border-slate-800">
                    <div className="flex items-center gap-2">
                        <Scale className="h-4 w-4 text-slate-400" />
                        <h2 className="text-sm font-semibold text-slate-900 dark:text-white">Reconciliation review</h2>
                    </div>
                    <button
                        type="button"
                        onClick={onGoToStatement}
                        className="inline-flex cursor-pointer items-center gap-1 text-xs font-medium text-slate-500 hover:text-[#1E7E5F] dark:text-slate-400 dark:hover:text-emerald-300"
                    >
                        View statement
                        <ChevronRight className="h-3.5 w-3.5" />
                    </button>
                </div>

                {/* Body */}
                <div className="flex-1 space-y-6 p-5 sm:p-6">
                    {/* Status callout */}
                    <div className="flex items-start gap-3">
                        {isCompleted ? (
                            <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-emerald-50 text-[#1E7E5F] dark:bg-emerald-950/60 dark:text-emerald-300">
                                <Lock className="h-4 w-4" />
                            </span>
                        ) : isReadyToFinalize && allLinesResolved ? (
                            <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-emerald-50 text-[#1E7E5F] dark:bg-emerald-950/60 dark:text-emerald-300">
                                <CheckCircle2 className="h-4 w-4" />
                            </span>
                        ) : (
                            <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-amber-50 text-amber-600 dark:bg-amber-950/50 dark:text-amber-400">
                                <AlertCircle className="h-4 w-4" />
                            </span>
                        )}
                        <div className="min-w-0">
                            <h3 className="text-base font-bold text-slate-900 dark:text-white">
                                {isCompleted
                                    ? 'Reconciliation finalized.'
                                    : isReadyToFinalize && allLinesResolved
                                      ? 'Your statement and books agree.'
                                      : unmatchedStatementLines.length > 0
                                        ? `${unmatchedStatementLines.length} statement ${unmatchedStatementLines.length === 1 ? 'line still needs' : 'lines still need'} matching`
                                        : 'Your statement and cleared books do not agree yet.'}
                            </h3>
                            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                {isCompleted
                                    ? 'All matched ledger lines for this period are locked.'
                                    : isReadyToFinalize && allLinesResolved
                                      ? `All ${totalCount} lines are matched. Review the totals, then finalize.`
                                      : unmatchedStatementLines.length > 0
                                        ? 'Match or ignore the remaining lines to bring the difference to zero before finalizing.'
                                        : 'Review the ending balance or check matched entries to bring the difference to zero.'}
                            </p>
                        </div>
                    </div>

                    {/* Balance breakdown */}
                    <div>
                        <h4 className="mb-2.5 text-xs font-semibold text-slate-700 dark:text-slate-200">
                            Balance breakdown
                        </h4>
                        <div className="overflow-hidden rounded-xl border border-slate-200 dark:border-slate-800">
                            <table className="w-full text-left text-xs">
                                <thead>
                                    <tr className="border-b border-slate-200 bg-slate-50/70 text-[11px] font-medium text-slate-500 dark:border-slate-800 dark:bg-slate-800/40 dark:text-slate-400">
                                        <th className="px-4 py-2.5 font-medium" />
                                        <th className="px-4 py-2.5 text-right font-medium">Statement</th>
                                        <th className="px-4 py-2.5 text-right font-medium">Cleared books</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 font-mono dark:divide-slate-800/80">
                                    <tr>
                                        <td className="px-4 py-2.5 font-sans text-slate-600 dark:text-slate-300">
                                            Opening balance
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-slate-800 dark:text-slate-200">
                                            {formatMoney(reconciliation.opening_balance, currency)}
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-slate-800 dark:text-slate-200">
                                            {formatMoney(reconciliation.opening_balance, currency)}
                                        </td>
                                    </tr>
                                    <tr>
                                        <td className="px-4 py-2.5 font-sans text-slate-600 dark:text-slate-300">
                                            Deposits
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-[#1E7E5F] dark:text-emerald-400">
                                            +{formatMoney(summary.bankDeposits, currency)}
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-[#1E7E5F] dark:text-emerald-400">
                                            +{formatMoney(summary.ledgerDeposits, currency)}
                                        </td>
                                    </tr>
                                    <tr>
                                        <td className="px-4 py-2.5 font-sans text-slate-600 dark:text-slate-300">
                                            Withdrawals
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-slate-800 dark:text-slate-200">
                                            -{formatMoney(summary.bankWithdrawals, currency)}
                                        </td>
                                        <td className="tabular-figures px-4 py-2.5 text-right text-slate-800 dark:text-slate-200">
                                            -{formatMoney(summary.ledgerWithdrawals, currency)}
                                        </td>
                                    </tr>
                                    <tr className="bg-slate-50/70 font-bold dark:bg-slate-800/40">
                                        <td className="px-4 py-3 font-sans text-slate-900 dark:text-white">
                                            Ending balance
                                        </td>
                                        <td className="tabular-figures px-4 py-3 text-right text-slate-900 dark:text-white">
                                            {formatMoney(summary.statementEndingBalance, currency)}
                                        </td>
                                        <td
                                            className={`tabular-figures px-4 py-3 text-right ${
                                                summary.isBalanced
                                                    ? 'text-[#1E7E5F] dark:text-emerald-400'
                                                    : 'text-amber-600 dark:text-amber-400'
                                            }`}
                                        >
                                            {formatMoney(summary.clearedEndingBalance, currency)}
                                        </td>
                                    </tr>
                                </tbody>
                            </table>
                        </div>
                    </div>

                    {/* Remaining matches list OR Ready check summary */}
                    {unmatchedStatementLines.length > 0 ? (
                        <div>
                            <div className="mb-2.5 flex items-center justify-between gap-2">
                                <h4 className="text-xs font-semibold text-slate-700 dark:text-slate-200">
                                    Remaining matches
                                </h4>
                                <span className="font-mono text-[11px] text-slate-400 dark:text-slate-500">
                                    {unmatchedStatementLines.length}{' '}
                                    {unmatchedStatementLines.length === 1 ? 'line' : 'lines'}
                                    {pageCount > 0 ? ` · ${pageCount} ${pageCount === 1 ? 'page' : 'pages'}` : ''}
                                </span>
                            </div>
                            <div className="divide-y divide-slate-100 overflow-hidden rounded-xl border border-slate-200 dark:divide-slate-800 dark:border-slate-800">
                                {unmatchedStatementLines.map((line) => {
                                    const page = pageByLineId.get(line.id);
                                    return (
                                        <div
                                            key={line.id}
                                            className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 hover:bg-slate-50/70 dark:hover:bg-slate-800/40"
                                        >
                                            <div className="flex min-w-0 flex-1 basis-full items-baseline gap-3 sm:basis-auto">
                                                <span className="shrink-0 font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                                    {line.transaction_date}
                                                </span>
                                                <div className="min-w-0">
                                                    <p className="text-xs font-semibold break-words text-slate-900 sm:truncate dark:text-white">
                                                        {line.description}
                                                    </p>
                                                    <p className="font-mono text-[10px] break-all text-slate-400 sm:truncate dark:text-slate-500">
                                                        {line.reference ? `${line.reference} · ` : ''}
                                                        {page !== undefined ? `Page ${page + 1}` : 'Statement line'}
                                                    </p>
                                                </div>
                                            </div>
                                            <div className="flex w-full shrink-0 items-center justify-end gap-3 sm:w-auto">
                                                <span
                                                    className={`tabular-figures font-mono text-xs font-semibold ${
                                                        line.amount.startsWith('-')
                                                            ? 'text-slate-900 dark:text-slate-100'
                                                            : 'text-[#1E7E5F] dark:text-emerald-400'
                                                    }`}
                                                >
                                                    {formatMoney(line.amount, currency)}
                                                </span>
                                                <button
                                                    type="button"
                                                    onClick={() => onGoToMatching(line.id)}
                                                    className="inline-flex cursor-pointer items-center gap-0.5 text-xs font-semibold text-[#1E7E5F] hover:underline dark:text-emerald-400"
                                                >
                                                    Match
                                                    <ChevronRight className="h-3.5 w-3.5" />
                                                </button>
                                            </div>
                                        </div>
                                    );
                                })}
                            </div>
                        </div>
                    ) : (
                        <div className="space-y-3">
                            <div className="divide-y divide-slate-100 rounded-xl border border-slate-200 dark:divide-slate-800 dark:border-slate-800">
                                <div className="flex items-center justify-between gap-2 px-4 py-3 text-xs">
                                    <span className="inline-flex items-center gap-2 font-medium text-slate-800 dark:text-slate-200">
                                        <CheckCircle2 className="h-4 w-4 text-[#1E7E5F]" />
                                        {matchedCount} of {totalCount} statement lines matched
                                    </span>
                                    <button
                                        type="button"
                                        onClick={() => onGoToMatching()}
                                        className="inline-flex cursor-pointer items-center gap-0.5 text-xs font-medium text-slate-500 hover:text-[#1E7E5F] dark:text-slate-400 dark:hover:text-emerald-300"
                                    >
                                        Review matches
                                        <ChevronRight className="h-3.5 w-3.5" />
                                    </button>
                                </div>
                                <div className="flex items-center justify-between gap-2 px-4 py-3 text-xs">
                                    <span className="inline-flex items-center gap-2 font-medium text-slate-800 dark:text-slate-200">
                                        <CheckCircle2 className="h-4 w-4 text-[#1E7E5F]" />
                                        {ignoredStatementLines.length === 0
                                            ? 'No ignored statement lines'
                                            : `${ignoredStatementLines.length} ignored statement ${ignoredStatementLines.length === 1 ? 'line' : 'lines'}`}
                                    </span>
                                    {ignoredStatementLines.length > 0 && (
                                        <button
                                            type="button"
                                            onClick={() => onGoToMatching()}
                                            className="inline-flex cursor-pointer items-center gap-0.5 text-xs font-medium text-slate-500 hover:text-[#1E7E5F] dark:text-slate-400"
                                        >
                                            Review
                                            <ChevronRight className="h-3.5 w-3.5" />
                                        </button>
                                    )}
                                </div>
                            </div>

                            {/* Notes prompt card */}
                            <div className="flex items-center justify-between gap-3 rounded-xl border border-dashed border-slate-200 bg-slate-50/40 px-4 py-3.5 dark:border-slate-700 dark:bg-slate-800/30">
                                <div>
                                    <p className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                                        Reconciliation notes
                                    </p>
                                    <p className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">
                                        {comments.length > 0
                                            ? `${comments.length} ${comments.length === 1 ? 'note' : 'notes'} recorded for audit.`
                                            : 'Optional — record anything an auditor should know about this period.'}
                                    </p>
                                </div>
                                <button
                                    type="button"
                                    onClick={() => setTab('notes')}
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                                >
                                    {comments.length > 0 ? 'View notes' : 'Add a note'}
                                    <Plus className="h-3.5 w-3.5" />
                                </button>
                            </div>
                        </div>
                    )}
                </div>

                {/* Footer lock note */}
                <div className="flex items-center gap-2 border-t border-slate-100 bg-slate-50/50 px-5 py-2.5 text-[11px] text-slate-400 dark:border-slate-800 dark:bg-slate-900 dark:text-slate-500">
                    <Lock className="h-3.5 w-3.5 shrink-0" />
                    <span>Finalizing locks the matched ledger lines for this period.</span>
                </div>
            </section>

            {/* Right: Finalize reconciliation sidebar */}
            <aside data-recon-finalize-sidebar className="flex min-w-0 flex-col bg-white dark:bg-slate-900">
                <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
                    <h2 className="text-sm font-semibold text-slate-900 dark:text-white">Finalize reconciliation</h2>
                    {!readOnly && (
                        <button
                            type="button"
                            onClick={onOpenReconfigureModal}
                            title="Reconfigure statement dates & balances"
                            aria-label="Reconfigure statement details"
                            className="cursor-pointer rounded-md p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200"
                        >
                            <MoreHorizontal className="h-4 w-4" />
                        </button>
                    )}
                </div>

                {/* Underline Tabs */}
                <div className="flex items-center gap-5 border-b border-slate-200 px-4 text-xs font-medium dark:border-slate-800">
                    {(['summary', 'notes', 'activity'] as const).map((t) => {
                        const active = tab === t;
                        const label =
                            t === 'summary'
                                ? 'Summary'
                                : t === 'notes'
                                  ? `Notes${comments.length > 0 ? ` (${comments.length})` : ''}`
                                  : 'Activity';
                        return (
                            <button
                                key={t}
                                type="button"
                                data-sidebar-tab={t === 'notes' ? 'comments' : t}
                                onClick={() => setTab(t)}
                                className={`cursor-pointer border-b-2 py-2.5 transition-colors ${
                                    active
                                        ? 'border-[#1E7E5F] font-semibold text-slate-900 dark:text-white'
                                        : 'border-transparent text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200'
                                }`}
                            >
                                {label}
                            </button>
                        );
                    })}
                </div>

                {/* Body */}
                <div className="min-h-0 flex-1 overflow-y-auto p-4">
                    {tab === 'summary' && (
                        <div className="space-y-4">
                            {/* Status pill */}
                            <div>
                                {isCompleted ? (
                                    <span className="inline-flex items-center gap-1.5 rounded-full bg-emerald-50 px-2.5 py-1 text-[11px] font-semibold text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/60 dark:text-emerald-300 dark:ring-emerald-800">
                                        <span className="h-1.5 w-1.5 rounded-full bg-[#1E7E5F]" />
                                        Finalized
                                    </span>
                                ) : isReadyToFinalize ? (
                                    <span className="inline-flex items-center gap-1.5 rounded-full bg-emerald-50 px-2.5 py-1 text-[11px] font-semibold text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/60 dark:text-emerald-300 dark:ring-emerald-800">
                                        <span className="h-1.5 w-1.5 rounded-full bg-[#1E7E5F]" />
                                        Ready to finalize
                                    </span>
                                ) : (
                                    <span className="inline-flex items-center gap-1.5 rounded-full bg-amber-50 px-2.5 py-1 text-[11px] font-semibold text-amber-700 ring-1 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-800">
                                        <span className="h-1.5 w-1.5 rounded-full bg-amber-500" />
                                        Not ready to finalize
                                    </span>
                                )}
                            </div>

                            {/* Big difference figure */}
                            <div>
                                <p className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                    Reconciliation difference
                                </p>
                                <p
                                    data-recon-difference
                                    className={`tabular-figures mt-1 font-mono text-2xl font-bold ${
                                        summary.isBalanced
                                            ? 'text-[#1E7E5F] dark:text-emerald-400'
                                            : 'text-amber-600 dark:text-amber-400'
                                    }`}
                                >
                                    {formatMoney(summary.difference, currency)}
                                </p>
                                <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                    {summary.isBalanced
                                        ? 'Statement and books agree.'
                                        : 'Difference between statement and cleared books.'}
                                </p>
                            </div>

                            {/* Account metadata */}
                            <div className="space-y-1.5 rounded-xl border border-slate-200 bg-slate-50/70 p-3 text-xs dark:border-slate-800 dark:bg-slate-800/40">
                                <div className="flex items-center justify-between gap-2">
                                    <span className="text-slate-500 dark:text-slate-400">Account</span>
                                    <span className="truncate font-semibold text-slate-900 dark:text-white">
                                        {reconciliation.financial_account_name}
                                    </span>
                                </div>
                                <div className="flex items-center justify-between gap-2">
                                    <span className="text-slate-500 dark:text-slate-400">Period</span>
                                    <span className="font-mono text-[11px] text-slate-700 dark:text-slate-200">
                                        {reconciliation.statement_start_date} – {reconciliation.statement_end_date}
                                    </span>
                                </div>
                                <div className="flex items-center justify-between gap-2">
                                    <span className="text-slate-500 dark:text-slate-400">Currency</span>
                                    <span className="font-mono text-[11px] text-slate-700 dark:text-slate-200">
                                        {currency}
                                    </span>
                                </div>
                            </div>

                            {/* Final checks */}
                            <div className="space-y-2">
                                <p className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                    Final checks
                                </p>
                                <ul className="space-y-1.5 text-xs">
                                    <li className="flex items-center gap-2 text-slate-700 dark:text-slate-200">
                                        <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                        <span>Statement confirmed</span>
                                    </li>
                                    <li className="flex items-center gap-2 text-slate-700 dark:text-slate-200">
                                        {allLinesResolved ? (
                                            <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                        ) : (
                                            <Circle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                                        )}
                                        <span>
                                            {matchedCount} of {totalCount} lines matched
                                        </span>
                                    </li>
                                    <li className="flex items-center gap-2 text-slate-700 dark:text-slate-200">
                                        {summary.isBalanced ? (
                                            <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                        ) : (
                                            <Circle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                                        )}
                                        <span>
                                            {summary.isBalanced ? 'Difference is zero' : 'Difference needs resolving'}
                                        </span>
                                    </li>
                                </ul>
                            </div>

                            {/* Lock info callout */}
                            <div className="flex items-start gap-2 rounded-lg border border-slate-200 bg-slate-50/70 p-2.5 text-[11px] text-slate-500 dark:border-slate-800 dark:bg-slate-800/40 dark:text-slate-400">
                                <Lock className="mt-0.5 h-3.5 w-3.5 shrink-0 text-slate-400" />
                                <span>
                                    Finalizing locks this reconciliation and its matched ledger lines. You can reopen it
                                    if changes are needed.
                                </span>
                            </div>
                        </div>
                    )}

                    {tab === 'notes' && (
                        <ReconciliationNotesTab
                            reconciliation={reconciliation}
                            currency={currency}
                            comments={comments}
                            allowComment={allowComment}
                            canDeleteAnyComment={canDeleteAnyComment}
                            currentUserId={currentUserId}
                            isBusy={isBusy}
                            onFocusStatementLine={onFocusStatementLine}
                            onHoverStatementLine={onHoverStatementLine}
                            onAddComment={onAddComment}
                            onDeleteComment={onDeleteComment}
                        />
                    )}

                    {tab === 'activity' && <ReconciliationActivityTab reconciliation={reconciliation} />}
                </div>

                {/* Footer CTAs */}
                <div className="space-y-2 border-t border-slate-200 p-4 dark:border-slate-800">
                    {isCompleted ? (
                        <>
                            {allowReopen && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={onOpenReopenModal}
                                    className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-lg border border-amber-300 bg-amber-50 px-4 py-2.5 text-xs font-semibold text-amber-900 hover:bg-amber-100 disabled:opacity-50 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-200"
                                >
                                    <RotateCcw className="h-3.5 w-3.5" />
                                    Reopen reconciliation
                                </button>
                            )}
                            <button
                                type="button"
                                onClick={() => onGoToMatching()}
                                className="inline-flex w-full cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                            >
                                View matched entries
                            </button>
                        </>
                    ) : isReadyToFinalize && !readOnly ? (
                        <>
                            <button
                                type="button"
                                data-finalize-reconciliation
                                disabled={isBusy}
                                onClick={onOpenFinalizeModal}
                                className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-lg bg-[#1E7E5F] px-4 py-2.5 text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#17654c] disabled:opacity-50"
                            >
                                <Lock className="h-3.5 w-3.5" />
                                Finalize reconciliation
                            </button>
                            <button
                                type="button"
                                onClick={() => onGoToMatching()}
                                className="inline-flex w-full cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                            >
                                Back to matching
                            </button>
                        </>
                    ) : (
                        <>
                            <button
                                type="button"
                                onClick={() => onGoToMatching()}
                                className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-lg bg-[#1E7E5F] px-4 py-2.5 text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#17654c]"
                            >
                                <span>Back to matching</span>
                                <ArrowRight className="h-3.5 w-3.5" />
                            </button>
                            <button
                                type="button"
                                disabled
                                className="inline-flex w-full cursor-not-allowed items-center justify-center gap-2 rounded-lg border border-slate-200 bg-slate-100 px-4 py-2 text-xs font-semibold text-slate-400 dark:border-slate-800 dark:bg-slate-800/60 dark:text-slate-500"
                            >
                                <Lock className="h-3.5 w-3.5" />
                                Finalize reconciliation
                            </button>
                            <p className="text-center text-[11px] text-slate-400 dark:text-slate-500">
                                {unmatchedStatementLines.length > 0
                                    ? `Resolve the ${unmatchedStatementLines.length} remaining ${unmatchedStatementLines.length === 1 ? 'line' : 'lines'} first.`
                                    : 'Bring the difference to zero first.'}
                            </p>
                        </>
                    )}
                </div>
            </aside>
        </div>
    );
}
