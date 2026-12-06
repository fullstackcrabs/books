import {
    AlertTriangle,
    ArrowRight,
    Check,
    CheckCircle2,
    EyeOff,
    Link2,
    Plus,
    RotateCcw,
    Sparkles,
    Unlink,
} from 'lucide-react';
import { useMemo, useState } from 'react';
import type {
    MatchSuggestion,
    ReconciliationCommentItem,
    ReconciliationDetail,
    ReconciliationException,
    ReconciliationLedgerLine,
    ReconciliationMatchItem,
    StatementLineItem,
    SuggestedTransactionPrefill,
} from '@/types/books';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import ReconciliationExceptionsTab from './ReconciliationExceptionsTab';
import { ReconciliationActivityTab, ReconciliationNotesTab } from './ReconciliationNotesActivityTabs';

interface ReconciliationMatchPanelProps {
    reconciliation: ReconciliationDetail;
    currency: string;
    selectedStatementLine: StatementLineItem | null;
    selectedStatementPage: number | null;
    selectedStatementLineIndex: number | null;
    candidateLedgerLine: ReconciliationLedgerLine | null;
    activeSuggestion?: MatchSuggestion | null;
    exceptions?: ReconciliationException[];
    matchedLedgerLine: ReconciliationLedgerLine | null;
    matchedRecord: ReconciliationMatchItem | null;
    unmatchedStatementLines: StatementLineItem[];
    ignoredStatementLines: StatementLineItem[];
    readOnly: boolean;
    allowComment: boolean;
    canDeleteAnyComment: boolean;
    currentUserId: string | number | null;
    comments: ReconciliationCommentItem[];
    isBusy: boolean;
    onConfirmMatch: (statementLineId: string, journalLineId: string) => void;
    onUnmatch: (matchId: string) => void;
    onChooseDifferentEntry: () => void;
    onToggleIgnore: (statementLineId: string, ignored: boolean) => void;
    onCreateTransaction: (statementLine: StatementLineItem) => void;
    onCreateFromException?: (prefill: SuggestedTransactionPrefill | null, statementLine?: StatementLineItem) => void;
    onInspectException?: (statementLineId: string, journalLineId?: string | null) => void;
    onSelectStatementLine: (statementLineId: string) => void;
    onFocusStatementLine: (lineId: string) => void;
    onHoverStatementLine: (lineId: string | null) => void;
    onContinueToReview: () => void;
    onAddComment?: (body: string, statementLineId: string | null) => Promise<boolean>;
    onDeleteComment?: (commentId: string) => Promise<void>;
}

type MatchSidebarTab = 'match' | 'issues' | 'notes' | 'activity';

function normalizeRef(ref: string | null | undefined): string {
    return (ref ?? '')
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9]/g, '');
}

export default function ReconciliationMatchPanel({
    reconciliation,
    currency,
    selectedStatementLine,
    selectedStatementPage,
    selectedStatementLineIndex,
    candidateLedgerLine,
    activeSuggestion = null,
    exceptions = [],
    matchedLedgerLine,
    matchedRecord,
    unmatchedStatementLines,
    ignoredStatementLines,
    readOnly,
    allowComment,
    canDeleteAnyComment,
    currentUserId,
    comments,
    isBusy,
    onConfirmMatch,
    onUnmatch,
    onChooseDifferentEntry,
    onToggleIgnore,
    onCreateTransaction,
    onCreateFromException,
    onInspectException,
    onSelectStatementLine,
    onFocusStatementLine,
    onHoverStatementLine,
    onContinueToReview,
    onAddComment,
    onDeleteComment,
}: ReconciliationMatchPanelProps) {
    const [tab, setTab] = useState<MatchSidebarTab>('match');

    const minorUnits = getCurrencyMeta(currency).minorUnits;
    const amountMatches =
        selectedStatementLine && candidateLedgerLine
            ? safeMoneyToMinorUnits(selectedStatementLine.amount, minorUnits) ===
              safeMoneyToMinorUnits(candidateLedgerLine.signed_amount, minorUnits)
            : false;

    const dateMatches =
        selectedStatementLine && candidateLedgerLine
            ? selectedStatementLine.transaction_date === candidateLedgerLine.entry_date
            : false;

    const refMatches =
        selectedStatementLine &&
        candidateLedgerLine &&
        Boolean(normalizeRef(selectedStatementLine.reference)) &&
        normalizeRef(selectedStatementLine.reference) === normalizeRef(candidateLedgerLine.reference);

    const statementLineById = useMemo(
        () => new Map(reconciliation.statement_lines.map((line) => [line.id, line])),
        [reconciliation.statement_lines],
    );

    const candidateSuggestion =
        activeSuggestion &&
        selectedStatementLine &&
        candidateLedgerLine &&
        activeSuggestion.statement_line_id === selectedStatementLine.id &&
        activeSuggestion.journal_line_id === candidateLedgerLine.journal_line_id
            ? activeSuggestion
            : null;

    return (
        <aside data-recon-match-panel className="flex h-full min-w-0 flex-col bg-white dark:bg-slate-900">
            {/* Header */}
            <div className="flex items-center justify-between border-b border-slate-200 px-3.5 py-2.5 dark:border-slate-800">
                <h2 className="text-xs font-semibold text-slate-900 dark:text-white">Confirm match</h2>
                {unmatchedStatementLines.length > 0 && (
                    <span className="tabular-figures rounded-full bg-amber-50 px-2 py-0.5 text-[10px] font-semibold text-amber-700 ring-1 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-800">
                        {unmatchedStatementLines.length} left
                    </span>
                )}
            </div>

            {/* Underline Tabs */}
            <div className="flex items-center gap-2.5 border-b border-slate-200 px-3 text-[11px] font-medium dark:border-slate-800">
                {(['match', 'issues', 'notes', 'activity'] as const).map((t) => {
                    const active = tab === t;
                    const label =
                        t === 'match'
                            ? 'Match'
                            : t === 'issues'
                              ? `Issues${exceptions.length > 0 ? ` (${exceptions.length})` : ''}`
                              : t === 'notes'
                                ? `Notes${comments.length > 0 ? ` (${comments.length})` : ''}`
                                : 'Activity';
                    return (
                        <button
                            key={t}
                            type="button"
                            data-sidebar-tab={t === 'notes' ? 'comments' : t}
                            onClick={() => setTab(t)}
                            className={`shrink-0 cursor-pointer border-b-2 py-2 whitespace-nowrap transition-colors ${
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
            <div className="min-h-0 flex-1 overflow-y-auto p-3.5">
                {tab === 'match' && (
                    <div className="space-y-3.5">
                        {selectedStatementLine ? (
                            <>
                                {/* Selected statement line header */}
                                <div>
                                    <p className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                        Selected statement line
                                    </p>
                                    <p className="mt-1 truncate text-sm font-bold text-slate-900 dark:text-white">
                                        {selectedStatementLine.description}
                                    </p>
                                    <p className="mt-0.5 font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                        {selectedStatementLine.transaction_date}
                                        {selectedStatementPage !== null ? ` · Page ${selectedStatementPage + 1}` : ''}
                                        {selectedStatementLineIndex !== null
                                            ? `, line ${selectedStatementLineIndex + 1}`
                                            : ''}
                                    </p>
                                </div>

                                {/* Matched state */}
                                {selectedStatementLine.status === 'matched' && matchedLedgerLine ? (
                                    <div className="space-y-3">
                                        <div className="overflow-hidden rounded-xl border border-emerald-200 bg-white dark:border-emerald-800/60 dark:bg-slate-900">
                                            <div className="p-3">
                                                <div className="flex items-center justify-between gap-2">
                                                    <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                                                        Bank statement
                                                    </span>
                                                    <span className="rounded-full bg-emerald-50 px-2 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300">
                                                        Matched
                                                    </span>
                                                </div>
                                                <p className="mt-1 text-xs font-semibold text-slate-900 dark:text-white">
                                                    {selectedStatementLine.description}
                                                </p>
                                                <div className="mt-1 flex items-center justify-between gap-2 font-mono text-[11px]">
                                                    <span className="truncate text-slate-500 dark:text-slate-400">
                                                        {selectedStatementLine.reference ||
                                                            selectedStatementLine.transaction_date}
                                                    </span>
                                                    <span className="tabular-figures shrink-0 font-bold text-slate-900 dark:text-white">
                                                        {formatMoney(selectedStatementLine.amount, currency)}
                                                    </span>
                                                </div>
                                            </div>
                                            <div className="relative flex items-center justify-center border-y border-emerald-100 bg-emerald-50/40 py-1 dark:border-emerald-900/60 dark:bg-emerald-950/20">
                                                <span className="inline-flex h-5 w-5 items-center justify-center rounded-full bg-white text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-slate-800 dark:text-emerald-300 dark:ring-emerald-800">
                                                    <Link2 className="h-3 w-3" />
                                                </span>
                                            </div>
                                            <div className="bg-emerald-50/30 p-3 dark:bg-emerald-950/10">
                                                <span className="text-[10px] font-semibold tracking-wider text-[#1E7E5F] uppercase dark:text-emerald-400">
                                                    Journal · {matchedLedgerLine.entry_number}
                                                </span>
                                                <p className="mt-1 text-xs font-semibold text-slate-900 dark:text-white">
                                                    {matchedLedgerLine.description || matchedLedgerLine.entry_number}
                                                </p>
                                                <div className="mt-1 flex items-center justify-between gap-2 font-mono text-[11px]">
                                                    <span className="truncate text-slate-500 dark:text-slate-400">
                                                        {matchedLedgerLine.reference || matchedLedgerLine.entry_date}
                                                    </span>
                                                    <span className="tabular-figures shrink-0 font-bold text-slate-900 dark:text-white">
                                                        {formatMoney(matchedLedgerLine.signed_amount, currency)}
                                                    </span>
                                                </div>
                                            </div>
                                        </div>

                                        {!readOnly && matchedRecord && (
                                            <button
                                                type="button"
                                                disabled={isBusy}
                                                onClick={() => onUnmatch(matchedRecord.id)}
                                                className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-2 text-xs font-semibold text-slate-700 hover:border-red-200 hover:bg-red-50 hover:text-red-700 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-red-950/40 dark:hover:text-red-300"
                                            >
                                                <Unlink className="h-3.5 w-3.5" />
                                                Unmatch entry
                                            </button>
                                        )}
                                    </div>
                                ) : selectedStatementLine.status === 'ignored' ? (
                                    /* Ignored state */
                                    <div className="space-y-3">
                                        <div className="rounded-xl border border-slate-200 bg-slate-50/80 p-3 dark:border-slate-700 dark:bg-slate-800/60">
                                            <div className="flex items-center justify-between gap-2">
                                                <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                                                    Ignored statement line
                                                </span>
                                                <span className="tabular-figures font-mono text-xs font-bold text-slate-700 dark:text-slate-200">
                                                    {formatMoney(selectedStatementLine.amount, currency)}
                                                </span>
                                            </div>
                                            <p className="mt-1 text-xs text-slate-600 dark:text-slate-300">
                                                This line is currently excluded from matching.
                                            </p>
                                        </div>
                                        {!readOnly && (
                                            <button
                                                type="button"
                                                disabled={isBusy}
                                                onClick={() => onToggleIgnore(selectedStatementLine.id, false)}
                                                className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-2 text-xs font-semibold text-slate-700 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                            >
                                                <RotateCcw className="h-3.5 w-3.5" />
                                                Restore statement line
                                            </button>
                                        )}
                                    </div>
                                ) : (
                                    /* Unmatched statement line comparison card */
                                    <div className="space-y-3">
                                        <div className="overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-900">
                                            {/* Bank statement top half */}
                                            <div className="p-3">
                                                <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                                    Bank statement
                                                </span>
                                                <p className="mt-1 text-xs font-semibold text-slate-900 dark:text-white">
                                                    {selectedStatementLine.description}
                                                </p>
                                                {selectedStatementLine.reference && (
                                                    <p className="mt-0.5 break-all font-mono text-[10px] text-slate-500 dark:text-slate-400">
                                                        {selectedStatementLine.reference}
                                                    </p>
                                                )}
                                                <div className="mt-1.5 flex items-center justify-between gap-2 font-mono text-[11px]">
                                                    <span className="text-slate-500 dark:text-slate-400">
                                                        {selectedStatementLine.transaction_date}
                                                    </span>
                                                    <span className="tabular-figures font-bold text-slate-900 dark:text-white">
                                                        {formatMoney(selectedStatementLine.amount, currency)}
                                                    </span>
                                                </div>
                                            </div>

                                            {/* Link icon divider */}
                                            <div className="relative flex items-center justify-center border-y border-slate-100 bg-slate-50/70 py-1 dark:border-slate-800 dark:bg-slate-800/40">
                                                <span className="inline-flex h-5 w-5 items-center justify-center rounded-full bg-white text-[#1E7E5F] ring-1 ring-slate-200 dark:bg-slate-800 dark:text-emerald-300 dark:ring-slate-700">
                                                    <Link2 className="h-3 w-3" />
                                                </span>
                                            </div>

                                            {/* Journal candidate bottom half */}
                                            {candidateLedgerLine ? (
                                                <div className="bg-emerald-50/25 p-3 dark:bg-emerald-950/15">
                                                    <span className="text-[10px] font-semibold tracking-wider text-[#1E7E5F] uppercase dark:text-emerald-400">
                                                        Journal · {candidateLedgerLine.entry_number}
                                                    </span>
                                                    <p className="mt-1 text-xs font-semibold text-slate-900 dark:text-white">
                                                        {candidateLedgerLine.description ||
                                                            candidateLedgerLine.entry_number}
                                                    </p>
                                                    {candidateLedgerLine.reference && (
                                                        <p className="mt-0.5 break-all font-mono text-[10px] text-slate-500 dark:text-slate-400">
                                                            {candidateLedgerLine.reference}
                                                        </p>
                                                    )}
                                                    <div className="mt-1.5 flex items-center justify-between gap-2 font-mono text-[11px]">
                                                        <span className="text-slate-500 dark:text-slate-400">
                                                            {candidateLedgerLine.entry_date}
                                                        </span>
                                                        <span className="tabular-figures font-bold text-slate-900 dark:text-white">
                                                            {formatMoney(candidateLedgerLine.signed_amount, currency)}
                                                        </span>
                                                    </div>
                                                </div>
                                            ) : (
                                                <div className="bg-slate-50/50 p-3 text-center dark:bg-slate-800/30">
                                                    <p className="text-xs font-medium text-slate-600 dark:text-slate-300">
                                                        No journal entry selected
                                                    </p>
                                                    <p className="mt-0.5 text-[11px] text-slate-400 dark:text-slate-500">
                                                        Pick an entry from the center list or create one.
                                                    </p>
                                                </div>
                                            )}
                                        </div>

                                        {/* Suggestion reasons / verification chips */}
                                        {candidateLedgerLine &&
                                            (candidateSuggestion && candidateSuggestion.reasons.length > 0 ? (
                                                <div className="space-y-1.5" data-match-panel-reasons>
                                                    <div className="flex items-center justify-between gap-2 text-[10px]">
                                                        <span className="inline-flex items-center gap-1 font-semibold text-[#1E7E5F] dark:text-emerald-300">
                                                            <Sparkles className="h-3 w-3" />
                                                            Why suggested
                                                        </span>
                                                        <span className="tabular-figures rounded bg-emerald-50 px-1.5 py-0.5 font-mono font-semibold text-[#1E7E5F] dark:bg-emerald-950/50 dark:text-emerald-300">
                                                            {candidateSuggestion.exact_match
                                                                ? `Exact · ${candidateSuggestion.score}%`
                                                                : `${candidateSuggestion.confidence} · ${candidateSuggestion.score}%`}
                                                        </span>
                                                    </div>
                                                    <div className="flex flex-wrap items-center gap-1">
                                                        {candidateSuggestion.reasons.map((reason) => (
                                                            <span
                                                                key={`${reason.code}:${reason.label}`}
                                                                className="inline-flex items-center gap-1 rounded-md bg-emerald-50 px-2 py-0.5 text-[11px] font-medium text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/50 dark:text-emerald-300 dark:ring-emerald-800"
                                                            >
                                                                <Check className="h-3 w-3 shrink-0" />
                                                                {reason.label}
                                                            </span>
                                                        ))}
                                                    </div>
                                                </div>
                                            ) : (
                                                <div className="flex flex-wrap items-center gap-1.5">
                                                    <span
                                                        className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium ${
                                                            amountMatches
                                                                ? 'bg-emerald-50 text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/50 dark:text-emerald-300 dark:ring-emerald-800'
                                                                : 'bg-amber-50 text-amber-700 ring-1 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-800'
                                                        }`}
                                                    >
                                                        {amountMatches ? (
                                                            <Check className="h-3 w-3" />
                                                        ) : (
                                                            <AlertTriangle className="h-3 w-3" />
                                                        )}
                                                        Amount
                                                    </span>
                                                    <span
                                                        className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium ${
                                                            dateMatches
                                                                ? 'bg-emerald-50 text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/50 dark:text-emerald-300 dark:ring-emerald-800'
                                                                : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-400'
                                                        }`}
                                                    >
                                                        {dateMatches && <Check className="h-3 w-3" />}
                                                        Date
                                                    </span>
                                                    <span
                                                        className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium ${
                                                            refMatches
                                                                ? 'bg-emerald-50 text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/50 dark:text-emerald-300 dark:ring-emerald-800'
                                                                : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-400'
                                                        }`}
                                                    >
                                                        {refMatches && <Check className="h-3 w-3" />}
                                                        Reference
                                                    </span>
                                                </div>
                                            ))}

                                        {/* Actions */}
                                        {!readOnly && (
                                            <div className="space-y-2 pt-1">
                                                {candidateLedgerLine ? (
                                                    <button
                                                        type="button"
                                                        data-confirm-match-next
                                                        disabled={isBusy}
                                                        onClick={() =>
                                                            onConfirmMatch(
                                                                selectedStatementLine.id,
                                                                candidateLedgerLine.journal_line_id,
                                                            )
                                                        }
                                                        className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-lg bg-[#1E7E5F] px-3.5 py-2.5 text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#17654c] disabled:cursor-not-allowed disabled:opacity-50"
                                                    >
                                                        <span>Confirm &amp; next</span>
                                                        <ArrowRight className="h-3.5 w-3.5" />
                                                        <kbd className="rounded bg-white/20 px-1.5 py-0.5 font-mono text-[10px]">
                                                            M
                                                        </kbd>
                                                    </button>
                                                ) : (
                                                    <button
                                                        type="button"
                                                        disabled={isBusy}
                                                        onClick={() => onCreateTransaction(selectedStatementLine)}
                                                        className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[#1E7E5F] px-3.5 py-2.5 text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#17654c] disabled:opacity-50"
                                                    >
                                                        <Plus className="h-3.5 w-3.5" />
                                                        Create transaction
                                                    </button>
                                                )}

                                                {candidateLedgerLine && (
                                                    <button
                                                        type="button"
                                                        disabled={isBusy}
                                                        onClick={onChooseDifferentEntry}
                                                        className="inline-flex w-full cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white px-3 py-2 text-xs font-medium text-slate-700 transition-colors hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                                                    >
                                                        Choose a different entry
                                                    </button>
                                                )}

                                                <button
                                                    type="button"
                                                    disabled={isBusy}
                                                    onClick={() => onToggleIgnore(selectedStatementLine.id, true)}
                                                    className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-700 disabled:opacity-50 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
                                                >
                                                    <EyeOff className="h-3.5 w-3.5" />
                                                    Ignore statement line
                                                </button>
                                            </div>
                                        )}
                                    </div>
                                )}
                            </>
                        ) : unmatchedStatementLines.length === 0 ? (
                            /* All lines matched */
                            <div className="space-y-3 rounded-xl border border-emerald-200 bg-emerald-50/50 p-4 text-center dark:border-emerald-800/60 dark:bg-emerald-950/20">
                                <CheckCircle2 className="mx-auto h-7 w-7 text-[#1E7E5F] dark:text-emerald-400" />
                                <div>
                                    <p className="text-sm font-bold text-slate-900 dark:text-white">
                                        All lines matched
                                    </p>
                                    <p className="mt-1 text-xs text-slate-600 dark:text-slate-300">
                                        {ignoredStatementLines.length > 0
                                            ? `${ignoredStatementLines.length} line(s) ignored.`
                                            : 'Every statement line has been matched.'}
                                    </p>
                                </div>
                                <button
                                    type="button"
                                    onClick={onContinueToReview}
                                    className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[#1E7E5F] px-3.5 py-2 text-xs font-semibold text-white hover:bg-[#17654c]"
                                >
                                    Review &amp; finalize
                                    <ArrowRight className="h-3.5 w-3.5" />
                                </button>
                            </div>
                        ) : (
                            /* Quick queue of unmatched statement lines */
                            <div className="space-y-2">
                                <p className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                    Unmatched statement lines ({unmatchedStatementLines.length})
                                </p>
                                <div className="space-y-1.5">
                                    {unmatchedStatementLines.map((line) => (
                                        <button
                                            key={line.id}
                                            type="button"
                                            onClick={() => onSelectStatementLine(line.id)}
                                            onMouseEnter={() => onHoverStatementLine(line.id)}
                                            onMouseLeave={() => onHoverStatementLine(null)}
                                            className="w-full cursor-pointer rounded-lg border border-amber-200 bg-amber-50/40 px-2.5 py-2 text-left transition-colors hover:border-amber-300 hover:bg-amber-50 dark:border-amber-800/60 dark:bg-amber-950/20"
                                        >
                                            <div className="flex items-center justify-between gap-2 font-mono text-[11px]">
                                                <span className="text-slate-500 dark:text-slate-400">
                                                    {line.transaction_date}
                                                </span>
                                                <span className="tabular-figures font-semibold text-slate-900 dark:text-white">
                                                    {formatMoney(line.amount, currency)}
                                                </span>
                                            </div>
                                            <p className="mt-0.5 truncate text-xs font-medium text-slate-800 dark:text-slate-200">
                                                {line.description}
                                            </p>
                                        </button>
                                    ))}
                                </div>
                            </div>
                        )}
                    </div>
                )}

                {tab === 'issues' && (
                    <ReconciliationExceptionsTab
                        exceptions={exceptions}
                        statementLineById={statementLineById}
                        currency={currency}
                        readOnly={readOnly}
                        isBusy={isBusy}
                        onInspectLine={(lineId, journalLineId) => {
                            if (onInspectException) {
                                onInspectException(lineId, journalLineId);
                            } else {
                                onSelectStatementLine(lineId);
                                onFocusStatementLine(lineId);
                            }
                            setTab('match');
                        }}
                        onHoverLine={onHoverStatementLine}
                        onCreateFromException={(prefill, stmt) => {
                            if (onCreateFromException) {
                                onCreateFromException(prefill, stmt);
                            } else if (stmt) {
                                onCreateTransaction(stmt);
                            }
                        }}
                        onDismissException={(lineId) => onToggleIgnore(lineId, true)}
                    />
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
        </aside>
    );
}
