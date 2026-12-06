import { Link } from '@inertiajs/react';
import {
    AlertTriangle,
    CheckCircle2,
    Clock,
    ClipboardList,
    Flag,
    Link2,
    Lock,
    MessageSquare,
    Plus,
    RotateCcw,
    Send,
    Trash2,
    Upload,
} from 'lucide-react';
import { useState } from 'react';
import type { ReconComputedSummary } from '@/components/reconciliations/helpers';
import type { BboxMatchCandidate } from '@/components/reconciliations/ReconciliationDocumentViewer';
import { formatMoney } from '@/lib/money';
import { workspacePath, type ReconciliationCommentItem, type ReconciliationDetail } from '@/types/books';

interface ReconciliationSidebarProps {
    slug: string;
    reconciliation: ReconciliationDetail;
    summary: ReconComputedSummary;
    currency: string;
    readOnly: boolean;
    allowReopen: boolean;
    allowComment?: boolean;
    canDeleteAnyComment?: boolean;
    currentUserId?: string | number | null;
    comments?: ReconciliationCommentItem[];
    isBusy: boolean;
    matchCandidateByLineId?: Map<string, BboxMatchCandidate>;
    onFocusStatementLine: (statementLineId: string) => void;
    onHoverStatementLine: (statementLineId: string | null) => void;
    onQuickMatch?: (statementLineId: string, journalLineId: string) => void;
    onToggleIgnore?: (statementLineId: string, ignored: boolean) => void;
    onAddComment?: (body: string, statementLineId: string | null) => Promise<boolean> | boolean;
    onDeleteComment?: (commentId: string) => Promise<void> | void;
    onOpenImportCsv: () => void;
    onOpenFinalize: () => void;
    onOpenReopen: () => void;
}

type SidebarTab = 'summary' | 'unmatched' | 'comments' | 'activity';

export function ReconciliationSidebar({
    slug,
    reconciliation,
    summary,
    currency,
    readOnly,
    allowReopen,
    allowComment = false,
    canDeleteAnyComment = false,
    currentUserId = null,
    comments = [],
    isBusy,
    matchCandidateByLineId,
    onFocusStatementLine,
    onHoverStatementLine,
    onQuickMatch,
    onToggleIgnore,
    onAddComment,
    onDeleteComment,
    onOpenImportCsv,
    onOpenFinalize,
    onOpenReopen,
}: ReconciliationSidebarProps) {
    const [tab, setTab] = useState<SidebarTab>('summary');
    const [commentBody, setCommentBody] = useState('');
    const [commentLineId, setCommentLineId] = useState<string>('');

    const statementLineMap = new Map(reconciliation.statement_lines.map((l) => [l.id, l]));

    const handleSubmitComment = async (e: React.FormEvent) => {
        e.preventDefault();
        const trimmed = commentBody.trim();
        if (!trimmed || !onAddComment || isBusy) return;
        const ok = await onAddComment(trimmed, commentLineId || null);
        if (ok) {
            setCommentBody('');
            setCommentLineId('');
        }
    };

    const matchedStatementIds = new Set(reconciliation.matches.map((m) => m.statement_line_id));
    const matchedLedgerIds = new Set(reconciliation.matches.map((m) => m.journal_line_id));

    const unmatchedStatementLines = reconciliation.statement_lines.filter(
        (line) => line.status !== 'ignored' && !matchedStatementIds.has(line.id),
    );
    const ignoredStatementLines = reconciliation.statement_lines.filter((line) => line.status === 'ignored');
    const unmatchedLedgerLines = reconciliation.ledger_lines.filter(
        (line) => !matchedLedgerIds.has(line.journal_line_id),
    );

    const activeStatementCount = reconciliation.statement_lines.filter((l) => l.status !== 'ignored').length;
    const matchPct = activeStatementCount > 0 ? Math.round((matchedStatementIds.size / activeStatementCount) * 100) : 0;

    return (
        <aside className="flex h-full flex-col overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
            {/* Tabs */}
            <div className="grid grid-cols-4 border-b border-slate-200 bg-slate-50 text-[10px] font-semibold dark:border-slate-700 dark:bg-slate-800">
                <button
                    type="button"
                    title="Summary"
                    onClick={() => setTab('summary')}
                    className={`flex min-w-0 cursor-pointer flex-col items-center justify-center gap-0.5 border-b-2 px-1 py-2 transition-colors ${
                        tab === 'summary'
                            ? 'border-[var(--color-app-header-teal)] text-[var(--color-app-header-teal)]'
                            : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200'
                    }`}
                >
                    <ClipboardList className="h-3.5 w-3.5 shrink-0" />
                    <span className="truncate">Summary</span>
                </button>
                <button
                    type="button"
                    title="Flags"
                    onClick={() => setTab('unmatched')}
                    className={`flex min-w-0 cursor-pointer flex-col items-center justify-center gap-0.5 border-b-2 px-1 py-2 transition-colors ${
                        tab === 'unmatched'
                            ? 'border-[var(--color-app-header-teal)] text-[var(--color-app-header-teal)]'
                            : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200'
                    }`}
                >
                    <div className="flex items-center gap-0.5">
                        <Flag className="h-3.5 w-3.5 shrink-0" />
                        {unmatchedStatementLines.length > 0 && (
                            <span className="rounded-full bg-amber-100 px-1 font-mono text-[9px] font-bold text-amber-800 dark:bg-amber-900/50 dark:text-amber-200">
                                {unmatchedStatementLines.length}
                            </span>
                        )}
                    </div>
                    <span className="truncate">Flags</span>
                </button>
                <button
                    type="button"
                    title="Notes"
                    data-sidebar-tab="comments"
                    onClick={() => setTab('comments')}
                    className={`flex min-w-0 cursor-pointer flex-col items-center justify-center gap-0.5 border-b-2 px-1 py-2 transition-colors ${
                        tab === 'comments'
                            ? 'border-[var(--color-app-header-teal)] text-[var(--color-app-header-teal)]'
                            : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200'
                    }`}
                >
                    <div className="flex items-center gap-0.5">
                        <MessageSquare className="h-3.5 w-3.5 shrink-0" />
                        {comments.length > 0 && (
                            <span className="rounded-full bg-teal-100 px-1 font-mono text-[9px] font-bold text-teal-800 dark:bg-teal-900/50 dark:text-teal-200">
                                {comments.length}
                            </span>
                        )}
                    </div>
                    <span className="truncate">Notes</span>
                </button>
                <button
                    type="button"
                    title="Activity"
                    onClick={() => setTab('activity')}
                    className={`flex min-w-0 cursor-pointer flex-col items-center justify-center gap-0.5 border-b-2 px-1 py-2 transition-colors ${
                        tab === 'activity'
                            ? 'border-[var(--color-app-header-teal)] text-[var(--color-app-header-teal)]'
                            : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200'
                    }`}
                >
                    <Clock className="h-3.5 w-3.5 shrink-0" />
                    <span className="truncate">Activity</span>
                </button>
            </div>

            <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
                {tab === 'summary' && (
                    <>
                        {/* Difference Callout */}
                        <div
                            className={`rounded-xl border p-3.5 ${
                                summary.isBalanced
                                    ? 'border-emerald-200 bg-emerald-50/70 dark:border-emerald-800/60 dark:bg-emerald-950/30'
                                    : 'border-amber-200 bg-amber-50/70 dark:border-amber-800/60 dark:bg-amber-950/30'
                            }`}
                        >
                            <div className="flex items-center justify-between">
                                <span className="text-[11px] font-semibold text-slate-600 uppercase dark:text-slate-300">
                                    Reconciliation Difference
                                </span>
                                {summary.isBalanced ? (
                                    <CheckCircle2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                                ) : (
                                    <AlertTriangle className="h-4 w-4 text-amber-600 dark:text-amber-400" />
                                )}
                            </div>
                            <div className="tabular-figures mt-1 font-mono text-lg font-bold text-slate-900 dark:text-white">
                                {formatMoney(summary.difference, currency)}
                            </div>
                            <p className="mt-0.5 text-[11px] text-slate-600 dark:text-slate-400">
                                {summary.isBalanced
                                    ? 'Statement ending balance matches cleared balance.'
                                    : 'Match remaining lines until difference reaches zero.'}
                            </p>
                        </div>

                        {/* Match Progress */}
                        <div className="space-y-1.5">
                            <div className="flex items-center justify-between text-[11px]">
                                <span className="font-semibold text-slate-600 dark:text-slate-300">
                                    Statement Match Progress
                                </span>
                                <span className="tabular-figures font-mono font-semibold text-slate-700 dark:text-slate-200">
                                    {matchedStatementIds.size} / {activeStatementCount} ({matchPct}%)
                                </span>
                            </div>
                            <div className="h-2 overflow-hidden rounded-full bg-slate-100 dark:bg-slate-700">
                                <div
                                    className="h-full rounded-full bg-[var(--color-app-header-teal)] transition-all"
                                    style={{ width: `${matchPct}%` }}
                                />
                            </div>
                        </div>

                        {/* Balance Breakdown */}
                        <dl className="space-y-2 rounded-xl border border-slate-200 p-3 dark:border-slate-700">
                            <div className="flex items-center justify-between">
                                <dt className="text-slate-500 dark:text-slate-400">Opening Balance</dt>
                                <dd className="tabular-figures font-mono font-semibold text-slate-900 dark:text-slate-100">
                                    {formatMoney(reconciliation.opening_balance, currency)}
                                </dd>
                            </div>
                            <div className="flex items-center justify-between">
                                <dt className="text-slate-500 dark:text-slate-400">Cleared Deposits</dt>
                                <dd className="tabular-figures font-mono font-semibold text-emerald-700 dark:text-emerald-400">
                                    +{formatMoney(summary.ledgerDeposits, currency)}
                                </dd>
                            </div>
                            <div className="flex items-center justify-between">
                                <dt className="text-slate-500 dark:text-slate-400">Cleared Withdrawals</dt>
                                <dd className="tabular-figures font-mono font-semibold text-slate-900 dark:text-slate-100">
                                    −{formatMoney(summary.ledgerWithdrawals, currency)}
                                </dd>
                            </div>
                            <div className="flex items-center justify-between border-t border-slate-200 pt-2 dark:border-slate-700">
                                <dt className="font-semibold text-slate-700 dark:text-slate-200">Cleared Balance</dt>
                                <dd className="tabular-figures font-mono font-bold text-slate-900 dark:text-white">
                                    {formatMoney(summary.clearedEndingBalance, currency)}
                                </dd>
                            </div>
                            <div className="flex items-center justify-between">
                                <dt className="font-semibold text-slate-700 dark:text-slate-200">Statement Ending</dt>
                                <dd className="tabular-figures font-mono font-bold text-slate-900 dark:text-white">
                                    {formatMoney(reconciliation.statement_ending_balance, currency)}
                                </dd>
                            </div>
                        </dl>

                        {/* Quick Actions */}
                        <div className="space-y-2 pt-1">
                            {!readOnly && (
                                <>
                                    <button
                                        type="button"
                                        disabled={isBusy}
                                        onClick={onOpenImportCsv}
                                        className="flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-2 font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                                    >
                                        <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                        Import Statement CSV
                                    </button>
                                    <button
                                        type="button"
                                        disabled={isBusy || !summary.isBalanced}
                                        onClick={onOpenFinalize}
                                        className="flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-3 py-2 font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                    >
                                        <CheckCircle2 className="h-3.5 w-3.5" />
                                        Finalize Reconciliation
                                    </button>
                                </>
                            )}
                            {reconciliation.status === 'completed' && allowReopen && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={onOpenReopen}
                                    className="flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 font-semibold text-amber-800 hover:bg-amber-100 disabled:opacity-50 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-200"
                                >
                                    <RotateCcw className="h-3.5 w-3.5" />
                                    Reopen Reconciliation
                                </button>
                            )}
                        </div>
                    </>
                )}

                {tab === 'unmatched' && (
                    <div className="space-y-4">
                        <div className="space-y-2">
                            <div className="flex items-center justify-between">
                                <span className="font-bold text-slate-700 dark:text-slate-200">
                                    Unmatched Statement Lines ({unmatchedStatementLines.length})
                                </span>
                            </div>
                            {unmatchedStatementLines.length === 0 ? (
                                <p className="rounded-lg bg-emerald-50/70 px-3 py-2.5 text-emerald-700 dark:bg-emerald-950/30 dark:text-emerald-300">
                                    All active statement lines are matched.
                                </p>
                            ) : (
                                <div className="space-y-2">
                                    {unmatchedStatementLines.map((line) => (
                                        <div
                                            key={line.id}
                                            onMouseEnter={() => onHoverStatementLine(line.id)}
                                            onMouseLeave={() => onHoverStatementLine(null)}
                                            className="rounded-lg border border-amber-200/80 bg-amber-50/40 p-2.5 transition-colors hover:border-amber-400 dark:border-amber-800/50 dark:bg-amber-950/20"
                                        >
                                            <button
                                                type="button"
                                                onClick={() => onFocusStatementLine(line.id)}
                                                onFocus={() => onHoverStatementLine(line.id)}
                                                onBlur={() => onHoverStatementLine(null)}
                                                className="block w-full cursor-pointer rounded text-left focus-visible:ring-2 focus-visible:ring-[var(--color-app-header-teal)] focus-visible:outline-none"
                                            >
                                                <div className="flex items-center justify-between gap-2">
                                                    <span className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                                        {line.transaction_date}
                                                    </span>
                                                    <span className="tabular-figures font-mono font-semibold text-slate-900 dark:text-slate-100">
                                                        {formatMoney(line.amount, currency)}
                                                    </span>
                                                </div>
                                                <p className="mt-0.5 truncate font-medium text-slate-800 dark:text-slate-200">
                                                    {line.description}
                                                </p>
                                            </button>
                                            {!readOnly && (
                                                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                                                    {matchCandidateByLineId?.get(line.id) && onQuickMatch && (
                                                        <button
                                                            type="button"
                                                            disabled={isBusy}
                                                            onClick={() => {
                                                                const cand = matchCandidateByLineId.get(line.id);
                                                                if (cand) onQuickMatch(line.id, cand.journalLineId);
                                                            }}
                                                            className="inline-flex cursor-pointer items-center gap-1 rounded-md bg-cyan-600 px-2 py-0.5 text-[11px] font-semibold text-white hover:bg-cyan-700 disabled:opacity-50"
                                                        >
                                                            <Link2 className="h-3 w-3" />
                                                            Link {matchCandidateByLineId.get(line.id)?.entryNumber}
                                                        </button>
                                                    )}
                                                    <Link
                                                        href={workspacePath(slug, '/transactions/create')}
                                                        className="inline-flex items-center gap-1 rounded-md bg-white px-2 py-0.5 text-[11px] font-semibold text-[var(--color-app-header-teal)] shadow-2xs ring-1 ring-slate-200 hover:bg-slate-50 dark:bg-slate-900 dark:ring-slate-700"
                                                    >
                                                        <Plus className="h-3 w-3" />
                                                        Record Transaction
                                                    </Link>
                                                </div>
                                            )}
                                        </div>
                                    ))}
                                </div>
                            )}
                        </div>

                        <div className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-700">
                            <span className="font-bold text-slate-700 dark:text-slate-200">
                                Unmatched Ledger Lines ({unmatchedLedgerLines.length})
                            </span>
                            {unmatchedLedgerLines.length === 0 ? (
                                <p className="text-slate-500 dark:text-slate-400">
                                    All posted ledger lines in this window are cleared.
                                </p>
                            ) : (
                                <div className="space-y-1.5">
                                    {unmatchedLedgerLines.slice(0, 10).map((line) => (
                                        <div
                                            key={line.journal_line_id}
                                            className="rounded-lg border border-slate-200 px-2.5 py-2 dark:border-slate-700"
                                        >
                                            <div className="flex items-center justify-between gap-2">
                                                <span className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                                    {line.entry_number}
                                                </span>
                                                <span className="tabular-figures font-mono font-semibold text-slate-800 dark:text-slate-200">
                                                    {formatMoney(line.signed_amount, currency)}
                                                </span>
                                            </div>
                                            <p className="mt-0.5 truncate text-slate-700 dark:text-slate-300">
                                                {line.description}
                                            </p>
                                        </div>
                                    ))}
                                </div>
                            )}
                        </div>
                        {ignoredStatementLines.length > 0 && (
                            <div className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-700">
                                <span className="font-bold text-slate-700 dark:text-slate-200">
                                    Ignored Statement Lines ({ignoredStatementLines.length})
                                </span>
                                <div className="space-y-1.5">
                                    {ignoredStatementLines.map((line) => (
                                        <div
                                            key={line.id}
                                            onMouseEnter={() => onHoverStatementLine(line.id)}
                                            onMouseLeave={() => onHoverStatementLine(null)}
                                            className="rounded-lg border border-slate-200 bg-slate-50/70 px-2.5 py-2 dark:border-slate-700 dark:bg-slate-900/40"
                                        >
                                            <div className="flex items-center justify-between gap-2">
                                                <span className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                                    {line.transaction_date}
                                                </span>
                                                <span className="tabular-figures font-mono font-semibold text-slate-700 dark:text-slate-300">
                                                    {formatMoney(line.amount, currency)}
                                                </span>
                                            </div>
                                            <p className="mt-0.5 truncate text-slate-600 dark:text-slate-400">
                                                {line.description}
                                            </p>
                                            {!readOnly && onToggleIgnore && (
                                                <button
                                                    type="button"
                                                    disabled={isBusy}
                                                    onClick={() => onToggleIgnore(line.id, false)}
                                                    className="mt-1.5 inline-flex cursor-pointer items-center gap-1 rounded-md bg-white px-2 py-0.5 text-[11px] font-semibold text-slate-700 ring-1 ring-slate-200 hover:bg-slate-50 disabled:opacity-50 dark:bg-slate-800 dark:text-slate-200 dark:ring-slate-700"
                                                >
                                                    <RotateCcw className="h-3 w-3" />
                                                    Restore line
                                                </button>
                                            )}
                                        </div>
                                    ))}
                                </div>
                            </div>
                        )}
                    </div>
                )}

                {tab === 'comments' && (
                    <div className="flex flex-col gap-3">
                        {comments.length === 0 ? (
                            <p className="rounded-lg border border-dashed border-slate-200 px-3 py-5 text-center text-xs text-slate-500 dark:border-slate-700 dark:text-slate-400">
                                No notes yet. Add review notes or link a note to a specific statement line.
                            </p>
                        ) : (
                            <div className="space-y-2">
                                {comments.map((comment) => {
                                    const linkedLine = comment.statement_line_id
                                        ? statementLineMap.get(comment.statement_line_id)
                                        : null;
                                    const canDelete =
                                        allowComment &&
                                        Boolean(onDeleteComment) &&
                                        (canDeleteAnyComment ||
                                            (currentUserId !== null &&
                                                String(comment.user_id) === String(currentUserId)));
                                    return (
                                        <div
                                            key={comment.id}
                                            data-recon-comment-id={comment.id}
                                            className="rounded-lg border border-slate-200 bg-slate-50/70 p-2.5 dark:border-slate-700 dark:bg-slate-900/50"
                                        >
                                            <div className="flex items-start justify-between gap-2">
                                                <div className="min-w-0">
                                                    <p className="truncate font-semibold text-slate-800 dark:text-slate-100">
                                                        {comment.user_name}
                                                    </p>
                                                    <p className="font-mono text-[10px] text-slate-400 dark:text-slate-500">
                                                        {comment.created_at.slice(0, 16).replace('T', ' ')}
                                                    </p>
                                                </div>
                                                {canDelete && (
                                                    <button
                                                        type="button"
                                                        disabled={isBusy}
                                                        onClick={() => void onDeleteComment?.(comment.id)}
                                                        aria-label="Delete comment"
                                                        className="cursor-pointer rounded p-1 text-slate-400 hover:bg-red-50 hover:text-red-600 disabled:opacity-50 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                                                    >
                                                        <Trash2 className="h-3 w-3" />
                                                    </button>
                                                )}
                                            </div>
                                            <p className="mt-1.5 whitespace-pre-wrap text-slate-700 dark:text-slate-200">
                                                {comment.body}
                                            </p>
                                            {linkedLine && (
                                                <button
                                                    type="button"
                                                    onClick={() => onFocusStatementLine(linkedLine.id)}
                                                    onMouseEnter={() => onHoverStatementLine(linkedLine.id)}
                                                    onMouseLeave={() => onHoverStatementLine(null)}
                                                    className="mt-2 inline-flex max-w-full cursor-pointer items-center gap-1 rounded-md bg-white px-2 py-0.5 text-[10px] font-medium text-[var(--color-app-header-teal)] ring-1 ring-teal-200 hover:bg-teal-50 dark:bg-slate-800 dark:text-teal-300 dark:ring-teal-800"
                                                >
                                                    <Link2 className="h-2.5 w-2.5 shrink-0" />
                                                    <span className="truncate">
                                                        {linkedLine.transaction_date} · {linkedLine.description}
                                                    </span>
                                                </button>
                                            )}
                                        </div>
                                    );
                                })}
                            </div>
                        )}

                        {allowComment && onAddComment && (
                            <form
                                onSubmit={(e) => void handleSubmitComment(e)}
                                className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-700"
                            >
                                <textarea
                                    rows={3}
                                    value={commentBody}
                                    onChange={(e) => setCommentBody(e.target.value)}
                                    placeholder="Add a reconciliation note…"
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-2 text-xs text-slate-900 placeholder:text-slate-400 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                                {reconciliation.statement_lines.length > 0 && (
                                    <select
                                        value={commentLineId}
                                        onChange={(e) => setCommentLineId(e.target.value)}
                                        aria-label="Link note to statement line"
                                        className="w-full rounded-lg border border-slate-200 bg-white px-2 py-1.5 text-[11px] text-slate-700 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                                    >
                                        <option value="">General note (no line linked)</option>
                                        {reconciliation.statement_lines.map((line) => (
                                            <option key={line.id} value={line.id}>
                                                {line.transaction_date} · {line.description} (
                                                {formatMoney(line.amount, currency)})
                                            </option>
                                        ))}
                                    </select>
                                )}
                                <button
                                    type="submit"
                                    disabled={isBusy || !commentBody.trim()}
                                    className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-3 py-1.5 text-xs font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                >
                                    <Send className="h-3 w-3" />
                                    {isBusy ? 'Posting…' : 'Post Note'}
                                </button>
                            </form>
                        )}
                    </div>
                )}

                {tab === 'activity' && (
                    <ol className="space-y-3 border-l-2 border-slate-200 pl-3 dark:border-slate-700">
                        <li>
                            <p className="font-semibold text-slate-800 dark:text-slate-200">
                                Statement window configured
                            </p>
                            <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                {reconciliation.statement_start_date} → {reconciliation.statement_end_date}
                            </p>
                        </li>
                        <li>
                            <p className="font-semibold text-slate-800 dark:text-slate-200">
                                {reconciliation.statement_lines.length} statement lines loaded
                            </p>
                            <p className="text-[11px] text-slate-500 dark:text-slate-400">
                                {reconciliation.matches.length} matched · {unmatchedStatementLines.length} unmatched
                            </p>
                        </li>
                        {reconciliation.status === 'completed' && (
                            <li>
                                <p className="inline-flex items-center gap-1 font-semibold text-emerald-700 dark:text-emerald-400">
                                    <Lock className="h-3 w-3" />
                                    Reconciliation finalized
                                </p>
                                {reconciliation.completed_at && (
                                    <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                        {reconciliation.completed_at.slice(0, 19).replace('T', ' ')}
                                    </p>
                                )}
                            </li>
                        )}
                    </ol>
                )}
            </div>
        </aside>
    );
}
