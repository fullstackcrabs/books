import { Link } from '@inertiajs/react';
import {
    Check,
    CheckCircle2,
    ChevronDown,
    ChevronRight,
    ExternalLink,
    FileSpreadsheet,
    Plus,
    RotateCcw,
    Search,
    Sparkles,
    Unlink,
    X,
} from 'lucide-react';
import { type RefObject, useMemo, useState } from 'react';
import { formatMoney } from '@/lib/money';
import {
    workspacePath,
    type MatchSuggestion,
    type ReconciliationLedgerLine,
    type ReconciliationMatchItem,
    type StatementLineItem,
} from '@/types/books';

export type JournalFilterTab = 'unmatched' | 'matched' | 'all';

interface ReconJournalWorkbenchProps {
    slug: string;
    currency: string;
    ledgerLines: ReconciliationLedgerLine[];
    matches: ReconciliationMatchItem[];
    ignoredStatementLines: StatementLineItem[];
    filterTab: JournalFilterTab;
    onFilterTabChange: (tab: JournalFilterTab) => void;
    searchQuery: string;
    onSearchChange: (value: string) => void;
    searchInputRef?: RefObject<HTMLInputElement | null>;
    selectedStatementLine: StatementLineItem | null;
    suggestedLedgerLineId: string | null;
    activeSuggestion?: MatchSuggestion | null;
    matchSuggestions?: MatchSuggestion[];
    chosenLedgerLineId: string | null;
    reconcileTargetLedgerId: string | null;
    hoveredLedgerLineId: string | null;
    flashMatchedLedgerLineId: string | null;
    readOnly: boolean;
    isBusy: boolean;
    onSelectLedgerLine: (ledgerLineId: string) => void;
    onHoverLedgerLine: (ledgerLineId: string | null) => void;
    onUnmatch: (matchId: string) => void;
    onAutoMatch?: (minConfidence: 'exact' | 'high') => void;
    onCancelReconcileMode: () => void;
    onCreateTransaction: () => void;
    onRestoreIgnoredLine: (statementLineId: string) => void;
    onHoverStatementLine: (statementLineId: string | null) => void;
    scrollContainerRef?: RefObject<HTMLDivElement | null>;
}

export default function ReconJournalWorkbench({
    slug,
    currency,
    ledgerLines,
    matches,
    ignoredStatementLines,
    filterTab,
    onFilterTabChange,
    searchQuery,
    onSearchChange,
    searchInputRef,
    selectedStatementLine,
    suggestedLedgerLineId,
    activeSuggestion = null,
    matchSuggestions = [],
    chosenLedgerLineId,
    reconcileTargetLedgerId,
    hoveredLedgerLineId,
    flashMatchedLedgerLineId,
    readOnly,
    isBusy,
    onSelectLedgerLine,
    onHoverLedgerLine,
    onUnmatch,
    onAutoMatch,
    onCancelReconcileMode,
    onCreateTransaction,
    onRestoreIgnoredLine,
    onHoverStatementLine,
    scrollContainerRef,
}: ReconJournalWorkbenchProps) {
    const [showMatchedAccordion, setShowMatchedAccordion] = useState(false);
    const [showIgnoredDrawer, setShowIgnoredDrawer] = useState(false);

    const matchByJournalLineId = useMemo(() => new Map(matches.map((m) => [m.journal_line_id, m])), [matches]);

    const totalCount = ledgerLines.length;
    const matchedLines = useMemo(
        () => ledgerLines.filter((l) => matchByJournalLineId.has(l.journal_line_id)),
        [ledgerLines, matchByJournalLineId],
    );
    const unmatchedLines = useMemo(
        () => ledgerLines.filter((l) => !matchByJournalLineId.has(l.journal_line_id)),
        [ledgerLines, matchByJournalLineId],
    );

    const normalizedQuery = searchQuery.trim().toLowerCase();
    const matchesSearch = (line: ReconciliationLedgerLine) => {
        if (!normalizedQuery) return true;
        return (
            (line.description ?? '').toLowerCase().includes(normalizedQuery) ||
            (line.reference ?? '').toLowerCase().includes(normalizedQuery) ||
            (line.party_name ?? '').toLowerCase().includes(normalizedQuery) ||
            line.entry_number.toLowerCase().includes(normalizedQuery) ||
            line.signed_amount.toLowerCase().includes(normalizedQuery)
        );
    };

    const filteredUnmatched = useMemo(
        () => unmatchedLines.filter(matchesSearch),
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [unmatchedLines, normalizedQuery],
    );
    const filteredMatched = useMemo(
        () => matchedLines.filter(matchesSearch),
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [matchedLines, normalizedQuery],
    );

    const activeCandidateId = chosenLedgerLineId ?? suggestedLedgerLineId;
    const highlightedCandidate = useMemo(() => {
        if (!selectedStatementLine || selectedStatementLine.status !== 'unmatched' || !activeCandidateId) {
            return null;
        }
        return filteredUnmatched.find((l) => l.journal_line_id === activeCandidateId) ?? null;
    }, [selectedStatementLine, activeCandidateId, filteredUnmatched]);

    const otherUnmatched = useMemo(() => {
        if (!highlightedCandidate) return filteredUnmatched;
        return filteredUnmatched.filter((l) => l.journal_line_id !== highlightedCandidate.journal_line_id);
    }, [filteredUnmatched, highlightedCandidate]);

    const reconcileTargetLine = useMemo(
        () =>
            reconcileTargetLedgerId
                ? (ledgerLines.find((l) => l.journal_line_id === reconcileTargetLedgerId) ?? null)
                : null,
        [reconcileTargetLedgerId, ledgerLines],
    );

    const exactSuggestionCount = useMemo(
        () => matchSuggestions.filter((s) => s.exact_match).length,
        [matchSuggestions],
    );
    const highSuggestionCount = useMemo(
        () => matchSuggestions.filter((s) => s.confidence === 'high').length,
        [matchSuggestions],
    );

    const renderLedgerRow = (line: ReconciliationLedgerLine, isSuggested = false) => {
        const match = matchByJournalLineId.get(line.journal_line_id);
        const isMatched = Boolean(match);
        const isHovered = hoveredLedgerLineId === line.journal_line_id;
        const isChosen = chosenLedgerLineId === line.journal_line_id;
        const isReconcileTarget = reconcileTargetLedgerId === line.journal_line_id;
        const isFlash = flashMatchedLedgerLineId === line.journal_line_id;
        const rowSuggestion =
            isSuggested && activeSuggestion && activeSuggestion.journal_line_id === line.journal_line_id
                ? activeSuggestion
                : null;

        return (
            <div
                key={line.journal_line_id}
                data-journal-line-id={line.journal_line_id}
                onMouseEnter={() => onHoverLedgerLine(line.journal_line_id)}
                onMouseLeave={() => onHoverLedgerLine(null)}
                onClick={() => onSelectLedgerLine(line.journal_line_id)}
                className={`group relative cursor-pointer border-b border-slate-100 px-3.5 py-2.5 transition-colors last:border-b-0 dark:border-slate-800/80 ${
                    isFlash
                        ? 'bg-emerald-100/70 dark:bg-emerald-950/50'
                        : isReconcileTarget
                          ? 'bg-cyan-50/80 ring-1 ring-inset ring-cyan-300 dark:bg-cyan-950/30 dark:ring-cyan-700'
                          : isSuggested || isChosen
                            ? 'bg-emerald-50/60 ring-1 ring-inset ring-emerald-200/80 dark:bg-emerald-950/25 dark:ring-emerald-800/70'
                            : isHovered
                              ? 'bg-slate-50 dark:bg-slate-800/60'
                              : 'bg-white hover:bg-slate-50/80 dark:bg-slate-900 dark:hover:bg-slate-800/40'
                }`}
            >
                {(isSuggested || isChosen) && (
                    <span aria-hidden="true" className="absolute top-0 bottom-0 left-0 w-1 bg-[#1E7E5F]" />
                )}
                <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                            <p className="truncate text-xs font-semibold text-slate-900 dark:text-white">
                                {line.description || line.entry_number}
                            </p>
                            {isSuggested && !isMatched && (
                                <span className="inline-flex items-center gap-0.5 rounded bg-emerald-100 px-1.5 py-0.5 text-[10px] font-semibold text-[#1E7E5F] dark:bg-emerald-950/60 dark:text-emerald-300">
                                    <Sparkles className="h-2.5 w-2.5" />
                                    {rowSuggestion?.exact_match
                                        ? 'Exact match'
                                        : rowSuggestion
                                          ? `Suggested · ${rowSuggestion.score}%`
                                          : 'Suggested'}
                                </span>
                            )}
                            {isMatched && (
                                <span className="inline-flex items-center gap-0.5 rounded bg-emerald-50 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-950/40 dark:text-emerald-300">
                                    <CheckCircle2 className="h-2.5 w-2.5" />
                                    Matched
                                </span>
                            )}
                        </div>
                        <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 font-mono text-[10px] text-slate-500 dark:text-slate-400">
                            <span>{line.entry_date}</span>
                            <span>·</span>
                            <Link
                                href={workspacePath(slug, `/transactions/${line.journal_id}`)}
                                onClick={(e) => e.stopPropagation()}
                                className="inline-flex items-center gap-0.5 font-semibold text-slate-600 hover:text-[#1E7E5F] hover:underline dark:text-slate-300 dark:hover:text-emerald-300"
                            >
                                {line.entry_number}
                                <ExternalLink className="h-2.5 w-2.5" />
                            </Link>
                            {line.reference && (
                                <>
                                    <span>·</span>
                                    <span className="break-all">{line.reference}</span>
                                </>
                            )}
                        </div>
                        {rowSuggestion && rowSuggestion.reasons.length > 0 && !isMatched && (
                            <div data-suggestion-reasons className="mt-1.5 flex flex-wrap items-center gap-1">
                                {rowSuggestion.reasons.map((reason) => (
                                    <span
                                        key={`${reason.code}:${reason.label}`}
                                        className="inline-flex items-center gap-0.5 rounded bg-emerald-50/90 px-1.5 py-0.5 text-[10px] font-medium text-[#1E7E5F] ring-1 ring-emerald-200/80 dark:bg-emerald-950/40 dark:text-emerald-300 dark:ring-emerald-800/60"
                                    >
                                        <Check className="h-2.5 w-2.5 shrink-0" />
                                        {reason.label}
                                    </span>
                                ))}
                            </div>
                        )}
                    </div>

                    <div className="flex shrink-0 flex-col items-end gap-1">
                        <span
                            className={`tabular-figures font-mono text-xs font-bold ${
                                line.signed_amount.startsWith('-')
                                    ? 'text-slate-900 dark:text-slate-100'
                                    : 'text-[#1E7E5F] dark:text-emerald-400'
                            }`}
                        >
                            {formatMoney(line.signed_amount, currency)}
                        </span>
                        {isMatched && match && !readOnly && (
                            <button
                                type="button"
                                disabled={isBusy}
                                onClick={(e) => {
                                    e.stopPropagation();
                                    onUnmatch(match.id);
                                }}
                                title="Unmatch entry"
                                className="inline-flex cursor-pointer items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] font-medium text-slate-400 opacity-0 transition-opacity group-hover:opacity-100 hover:bg-red-50 hover:text-red-600 focus:opacity-100 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                            >
                                <Unlink className="h-2.5 w-2.5" />
                                Unmatch
                            </button>
                        )}
                    </div>
                </div>
            </div>
        );
    };

    return (
        <section data-recon-journal-workbench className="flex h-full min-w-0 flex-col bg-white dark:bg-slate-900">
            {/* Header */}
            <div className="flex items-center justify-between gap-2 border-b border-slate-200 px-3.5 py-2.5 dark:border-slate-800">
                <div className="flex min-w-0 items-center gap-2">
                    <FileSpreadsheet className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                    <h2 className="truncate text-xs font-semibold text-slate-900 dark:text-white">Journal entries</h2>
                    <span className="rounded bg-slate-100 px-1.5 py-0.5 font-mono text-[10px] font-medium text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                        {currency}
                    </span>
                </div>
                {!readOnly && (
                    <button
                        type="button"
                        onClick={onCreateTransaction}
                        title="Create new transaction"
                        aria-label="Create new transaction"
                        className="inline-flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md border border-slate-200 bg-white text-slate-600 hover:bg-slate-50 hover:text-[#1E7E5F] dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
                    >
                        <Plus className="h-3.5 w-3.5" />
                    </button>
                )}
            </div>

            {/* Underline filter tabs */}
            <div className="flex items-center gap-4 border-b border-slate-200 px-3.5 text-xs font-medium dark:border-slate-800">
                {(
                    [
                        { id: 'unmatched', label: 'Unmatched', count: unmatchedLines.length },
                        { id: 'matched', label: 'Matched', count: matchedLines.length },
                        { id: 'all', label: 'All', count: totalCount },
                    ] as const
                ).map((item) => {
                    const active = filterTab === item.id;
                    return (
                        <button
                            key={item.id}
                            type="button"
                            data-journal-tab={item.id}
                            onClick={() => onFilterTabChange(item.id)}
                            className={`inline-flex cursor-pointer items-center gap-1.5 border-b-2 py-2 transition-colors ${
                                active
                                    ? 'border-[#1E7E5F] font-semibold text-slate-900 dark:text-white'
                                    : 'border-transparent text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200'
                            }`}
                        >
                            <span>{item.label}</span>
                            <span
                                className={`tabular-figures rounded-full px-1.5 py-0.2 text-[10px] font-semibold ${
                                    active
                                        ? 'bg-emerald-50 text-[#1E7E5F] dark:bg-emerald-950/60 dark:text-emerald-300'
                                        : 'bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400'
                                }`}
                            >
                                {item.count}
                            </span>
                        </button>
                    );
                })}
            </div>

            {/* Search bar */}
            <div className="border-b border-slate-100 px-3 py-2 dark:border-slate-800">
                <div className="relative">
                    <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                    <input
                        ref={searchInputRef}
                        type="text"
                        value={searchQuery}
                        onChange={(e) => onSearchChange(e.target.value)}
                        placeholder="Search description, reference or amount"
                        className="w-full rounded-lg border border-slate-200 bg-slate-50/70 py-1.5 pr-8 pl-8 text-xs text-slate-900 placeholder:text-slate-400 focus:border-[#1E7E5F] focus:bg-white focus:outline-none dark:border-slate-700 dark:bg-slate-800/60 dark:text-slate-100 dark:focus:bg-slate-900"
                    />
                    {searchQuery ? (
                        <button
                            type="button"
                            onClick={() => onSearchChange('')}
                            aria-label="Clear search"
                            className="absolute top-1/2 right-2 -translate-y-1/2 cursor-pointer rounded p-0.5 text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
                        >
                            <X className="h-3.5 w-3.5" />
                        </button>
                    ) : (
                        <kbd className="pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 rounded border border-slate-200 bg-white px-1.5 py-0.5 font-mono text-[10px] text-slate-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-500">
                            /
                        </kbd>
                    )}
                </div>
            </div>

            {/* Auto-Match & Bulk Confirm All Suggested bar */}
            {!readOnly && onAutoMatch && (exactSuggestionCount > 0 || highSuggestionCount > 0) && (
                <div
                    data-recon-automatch-bar
                    className="flex flex-wrap items-center justify-between gap-2 border-b border-emerald-200/80 bg-emerald-50/70 px-3 py-2 dark:border-emerald-900/60 dark:bg-emerald-950/30"
                >
                    <div className="flex min-w-0 items-center gap-1.5 text-[11px] font-medium text-emerald-900 dark:text-emerald-200">
                        <Sparkles className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F] dark:text-emerald-400" />
                        <span className="truncate">
                            {exactSuggestionCount > 0
                                ? `${exactSuggestionCount} exact suggested ${exactSuggestionCount === 1 ? 'match' : 'matches'} ready`
                                : `${highSuggestionCount} high-confidence ${highSuggestionCount === 1 ? 'match' : 'matches'} ready`}
                        </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                        {exactSuggestionCount > 0 && (
                            <button
                                type="button"
                                data-confirm-all-suggested
                                disabled={isBusy}
                                onClick={() => onAutoMatch('exact')}
                                className="inline-flex cursor-pointer items-center gap-1 rounded-md bg-[#1E7E5F] px-2.5 py-1 text-[11px] font-semibold text-white shadow-2xs transition-colors hover:bg-[#17654c] disabled:opacity-50"
                            >
                                <Check className="h-3 w-3 shrink-0" />
                                Confirm all suggested ({exactSuggestionCount})
                            </button>
                        )}
                        {highSuggestionCount > exactSuggestionCount && (
                            <button
                                type="button"
                                data-automatch-high
                                disabled={isBusy}
                                onClick={() => onAutoMatch('high')}
                                className="inline-flex cursor-pointer items-center gap-1 rounded-md border border-emerald-300 bg-white px-2 py-1 text-[11px] font-semibold text-[#1E7E5F] transition-colors hover:bg-emerald-50 disabled:opacity-50 dark:border-emerald-800 dark:bg-slate-900 dark:text-emerald-300 dark:hover:bg-emerald-950/40"
                            >
                                Auto-match high ({highSuggestionCount})
                            </button>
                        )}
                    </div>
                </div>
            )}

            {/* Bidirectional Reconcile Mode banner */}
            {reconcileTargetLine && !readOnly && (
                <div className="flex items-center justify-between gap-2 border-b border-cyan-200 bg-cyan-50 px-3.5 py-2 text-xs text-cyan-900 dark:border-cyan-800/60 dark:bg-cyan-950/40 dark:text-cyan-200">
                    <span className="truncate font-medium">
                        Matching <strong>{reconcileTargetLine.entry_number}</strong> — click a box on the bank statement
                    </span>
                    <button
                        type="button"
                        onClick={onCancelReconcileMode}
                        className="shrink-0 cursor-pointer rounded px-1.5 py-0.5 text-[11px] font-semibold text-cyan-800 hover:bg-cyan-100 dark:text-cyan-300 dark:hover:bg-cyan-900/50"
                    >
                        Cancel
                    </button>
                </div>
            )}

            {/* Scrollable entries list */}
            <div ref={scrollContainerRef} className="min-h-0 flex-1 overflow-y-auto">
                {filterTab === 'unmatched' && (
                    <div>
                        {highlightedCandidate && <div>{renderLedgerRow(highlightedCandidate, true)}</div>}

                        {otherUnmatched.length > 0 && (
                            <div>
                                {highlightedCandidate && (
                                    <div className="border-y border-slate-100 bg-slate-50/70 px-3.5 py-1.5 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-800 dark:bg-slate-800/40 dark:text-slate-500">
                                        Other unmatched entries
                                    </div>
                                )}
                                {otherUnmatched.map((line) => renderLedgerRow(line, false))}
                            </div>
                        )}

                        {filteredUnmatched.length === 0 && (
                            <div className="px-4 py-8 text-center">
                                <CheckCircle2 className="mx-auto h-6 w-6 text-[#1E7E5F]" />
                                <p className="mt-2 text-xs font-semibold text-slate-700 dark:text-slate-200">
                                    {searchQuery
                                        ? 'No unmatched entries match your search.'
                                        : 'All journal entries are matched!'}
                                </p>
                            </div>
                        )}

                        {/* Collapsible matched accordion */}
                        {filteredMatched.length > 0 && (
                            <div className="border-t border-slate-200 dark:border-slate-800">
                                <button
                                    type="button"
                                    onClick={() => setShowMatchedAccordion((v) => !v)}
                                    className="flex w-full cursor-pointer items-center justify-between bg-slate-50/70 px-3.5 py-2 text-[11px] font-semibold text-slate-600 hover:bg-slate-100/70 dark:bg-slate-800/40 dark:text-slate-300 dark:hover:bg-slate-800"
                                >
                                    <span className="inline-flex items-center gap-1.5">
                                        <CheckCircle2 className="h-3.5 w-3.5 text-[#1E7E5F]" />
                                        {filteredMatched.length} MATCHED
                                    </span>
                                    {showMatchedAccordion ? (
                                        <ChevronDown className="h-3.5 w-3.5 text-slate-400" />
                                    ) : (
                                        <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
                                    )}
                                </button>
                                {showMatchedAccordion && (
                                    <div>{filteredMatched.map((line) => renderLedgerRow(line, false))}</div>
                                )}
                            </div>
                        )}
                    </div>
                )}

                {filterTab === 'matched' && (
                    <div>
                        {filteredMatched.length === 0 ? (
                            <div className="px-4 py-8 text-center text-xs text-slate-500 dark:text-slate-400">
                                {searchQuery ? 'No matched entries match your search.' : 'No matched entries yet.'}
                            </div>
                        ) : (
                            filteredMatched.map((line) => renderLedgerRow(line, false))
                        )}
                    </div>
                )}

                {filterTab === 'all' && (
                    <div>
                        {filteredUnmatched.length === 0 && filteredMatched.length === 0 ? (
                            <div className="px-4 py-8 text-center text-xs text-slate-500 dark:text-slate-400">
                                No journal entries match your search.
                            </div>
                        ) : (
                            <>
                                {filteredUnmatched.map((line) =>
                                    renderLedgerRow(
                                        line,
                                        Boolean(
                                            highlightedCandidate &&
                                            line.journal_line_id === highlightedCandidate.journal_line_id,
                                        ),
                                    ),
                                )}
                                {filteredMatched.map((line) => renderLedgerRow(line, false))}
                            </>
                        )}
                    </div>
                )}

                {/* Inline ignored lines drawer */}
                {showIgnoredDrawer && ignoredStatementLines.length > 0 && (
                    <div className="border-t border-slate-200 bg-slate-50/80 p-3 dark:border-slate-800 dark:bg-slate-800/40">
                        <div className="mb-2 flex items-center justify-between">
                            <span className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">
                                Ignored statement lines ({ignoredStatementLines.length})
                            </span>
                            <button
                                type="button"
                                onClick={() => setShowIgnoredDrawer(false)}
                                className="cursor-pointer text-[11px] font-medium text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
                            >
                                Hide
                            </button>
                        </div>
                        <div className="space-y-1.5">
                            {ignoredStatementLines.map((line) => (
                                <div
                                    key={line.id}
                                    onMouseEnter={() => onHoverStatementLine(line.id)}
                                    onMouseLeave={() => onHoverStatementLine(null)}
                                    className="flex items-center justify-between gap-2 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-900"
                                >
                                    <div className="min-w-0">
                                        <p className="truncate font-medium text-slate-700 dark:text-slate-200">
                                            {line.description}
                                        </p>
                                        <p className="font-mono text-[10px] text-slate-400">
                                            {line.transaction_date} · {formatMoney(line.amount, currency)}
                                        </p>
                                    </div>
                                    {!readOnly && (
                                        <button
                                            type="button"
                                            disabled={isBusy}
                                            onClick={() => onRestoreIgnoredLine(line.id)}
                                            className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-md border border-slate-200 px-2 py-1 text-[11px] font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                        >
                                            <RotateCcw className="h-3 w-3" />
                                            Restore
                                        </button>
                                    )}
                                </div>
                            ))}
                        </div>
                    </div>
                )}
            </div>

            {/* Footer bar */}
            <div className="flex items-center justify-between gap-2 border-t border-slate-200 bg-slate-50/50 px-3.5 py-2 text-xs dark:border-slate-800 dark:bg-slate-900">
                {!readOnly ? (
                    <button
                        type="button"
                        onClick={onCreateTransaction}
                        className="inline-flex cursor-pointer items-center gap-1 font-medium text-slate-600 hover:text-[#1E7E5F] dark:text-slate-300 dark:hover:text-emerald-300"
                    >
                        <Plus className="h-3.5 w-3.5" />
                        Create transaction
                    </button>
                ) : (
                    <span className="text-[11px] text-slate-400">Read-only</span>
                )}
                <button
                    type="button"
                    disabled={ignoredStatementLines.length === 0}
                    onClick={() => setShowIgnoredDrawer((v) => !v)}
                    className="inline-flex cursor-pointer items-center gap-1 font-medium text-slate-500 hover:text-slate-800 disabled:cursor-default disabled:opacity-50 dark:text-slate-400 dark:hover:text-slate-200"
                >
                    <span>Ignored {ignoredStatementLines.length}</span>
                    <ChevronRight className="h-3.5 w-3.5" />
                </button>
            </div>
        </section>
    );
}
