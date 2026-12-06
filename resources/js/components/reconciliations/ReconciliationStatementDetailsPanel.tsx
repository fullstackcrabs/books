import { ArrowRight, Check, ChevronRight, Landmark, MoreHorizontal } from 'lucide-react';
import { type MutableRefObject, useCallback, useEffect, useState } from 'react';
import type { ReconciliationCommentItem, ReconciliationDetail } from '@/types/books';
import { EDITABLE_DECIMAL_RE, formatEditableDecimal } from './helpers';
import type { ReconfigureReconciliationPayload } from './ReconfigureReconciliationModal';
import { ReconciliationActivityTab, ReconciliationNotesTab } from './ReconciliationNotesActivityTabs';

interface ReconciliationStatementDetailsPanelProps {
    reconciliation: ReconciliationDetail;
    currency: string;
    pageCount: number;
    matchedCount: number;
    readOnly: boolean;
    allowComment: boolean;
    canDeleteAnyComment: boolean;
    currentUserId: string | number | null;
    comments: ReconciliationCommentItem[];
    isBusy: boolean;
    onSaveDetails: (payload: ReconfigureReconciliationPayload) => Promise<void>;
    onContinueToMatching: () => void;
    onOpenImportCsv: () => void;
    onOpenReconfigureModal: () => void;
    onFocusStatementLine: (lineId: string) => void;
    onHoverStatementLine: (lineId: string | null) => void;
    onAddComment?: (body: string, statementLineId: string | null) => Promise<boolean>;
    onDeleteComment?: (commentId: string) => Promise<void>;
    saveRef?: MutableRefObject<(() => Promise<boolean>) | null>;
}

type StatementTab = 'details' | 'notes' | 'activity';

export default function ReconciliationStatementDetailsPanel({
    reconciliation,
    currency,
    pageCount,
    matchedCount,
    readOnly,
    allowComment,
    canDeleteAnyComment,
    currentUserId,
    comments,
    isBusy,
    onSaveDetails,
    onContinueToMatching,
    onOpenImportCsv,
    onOpenReconfigureModal,
    onFocusStatementLine,
    onHoverStatementLine,
    onAddComment,
    onDeleteComment,
    saveRef,
}: ReconciliationStatementDetailsPanelProps) {
    const initialOpening = formatEditableDecimal(reconciliation.opening_balance);
    const initialEnding = formatEditableDecimal(reconciliation.statement_ending_balance);

    const [tab, setTab] = useState<StatementTab>('details');
    const [startDate, setStartDate] = useState(reconciliation.statement_start_date);
    const [endDate, setEndDate] = useState(reconciliation.statement_end_date);
    const [openingBalance, setOpeningBalance] = useState(initialOpening);
    const [endingBalance, setEndingBalance] = useState(initialEnding);
    const [error, setError] = useState<string | null>(null);
    const [saving, setSaving] = useState(false);

    useEffect(() => {
        setStartDate(reconciliation.statement_start_date);
        setEndDate(reconciliation.statement_end_date);
        setOpeningBalance(formatEditableDecimal(reconciliation.opening_balance));
        setEndingBalance(formatEditableDecimal(reconciliation.statement_ending_balance));
        setError(null);
    }, [
        reconciliation.statement_start_date,
        reconciliation.statement_end_date,
        reconciliation.opening_balance,
        reconciliation.statement_ending_balance,
    ]);

    const openingDirty = openingBalance.trim() !== initialOpening;
    const endingDirty = endingBalance.trim() !== initialEnding;
    const isDirty =
        startDate !== reconciliation.statement_start_date ||
        endDate !== reconciliation.statement_end_date ||
        openingDirty ||
        endingDirty;

    const saveIfDirty = useCallback(async (): Promise<boolean> => {
        if (!readOnly && isDirty) {
            if (!startDate || !endDate) {
                setError('Statement start and end dates are required.');
                return false;
            }
            if (startDate > endDate) {
                setError('Statement start date must be on or before end date.');
                return false;
            }
            const trimmedOpening = openingBalance.trim();
            const trimmedEnding = endingBalance.trim();
            if (openingDirty && trimmedOpening && !EDITABLE_DECIMAL_RE.test(trimmedOpening)) {
                setError('Opening balance must be a valid decimal amount (up to 8 decimals).');
                return false;
            }
            if (endingDirty && !EDITABLE_DECIMAL_RE.test(trimmedEnding)) {
                setError('Statement ending balance must be a valid decimal amount (up to 8 decimals).');
                return false;
            }
            setError(null);
            setSaving(true);
            try {
                await onSaveDetails({
                    statement_start_date: startDate,
                    statement_end_date: endDate,
                    beginning_balance: openingDirty ? trimmedOpening || null : reconciliation.opening_balance || null,
                    statement_ending_balance: endingDirty ? trimmedEnding : reconciliation.statement_ending_balance,
                });
                return true;
            } catch (err) {
                setError(err instanceof Error ? err.message : 'Could not update statement details.');
                return false;
            } finally {
                setSaving(false);
            }
        }
        return true;
    }, [
        readOnly,
        isDirty,
        openingDirty,
        endingDirty,
        startDate,
        endDate,
        openingBalance,
        endingBalance,
        reconciliation.opening_balance,
        reconciliation.statement_ending_balance,
        onSaveDetails,
    ]);

    useEffect(() => {
        if (!saveRef) return;
        saveRef.current = saveIfDirty;
        return () => {
            saveRef.current = null;
        };
    }, [saveRef, saveIfDirty]);

    const handleContinue = async () => {
        const ok = await saveIfDirty();
        if (ok) {
            onContinueToMatching();
        }
    };

    return (
        <aside data-recon-statement-details className="flex h-full min-w-0 flex-col bg-white dark:bg-slate-900">
            {/* Header */}
            <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
                <h2 className="text-sm font-semibold text-slate-900 dark:text-white">Statement details</h2>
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
                {(['details', 'notes', 'activity'] as const).map((t) => {
                    const active = tab === t;
                    const label =
                        t === 'details'
                            ? 'Details'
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
                {tab === 'details' && (
                    <div className="space-y-4">
                        {/* Connected account */}
                        <div>
                            <p className="mb-1.5 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                Connected account
                            </p>
                            <div className="flex items-center justify-between gap-2.5 rounded-xl border border-slate-200 bg-slate-50/60 px-3 py-2.5 dark:border-slate-800 dark:bg-slate-800/40">
                                <div className="flex min-w-0 items-center gap-2.5">
                                    <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-emerald-50 text-[#1E7E5F] dark:bg-emerald-950/60 dark:text-emerald-300">
                                        <Landmark className="h-4 w-4" />
                                    </div>
                                    <div className="min-w-0">
                                        <p className="truncate text-xs font-semibold text-slate-900 dark:text-white">
                                            {reconciliation.financial_account_name}
                                        </p>
                                        <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                            {currency}
                                        </p>
                                    </div>
                                </div>
                                <Check className="h-4 w-4 shrink-0 text-[#1E7E5F]" />
                            </div>
                        </div>

                        {/* Confirm your statement */}
                        <div className="space-y-3">
                            <div>
                                <h3 className="text-sm font-bold text-slate-900 dark:text-white">
                                    Confirm your statement
                                </h3>
                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                    Check the period and balances against the document before matching.
                                </p>
                            </div>

                            {error && (
                                <div className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700 dark:border-red-800/60 dark:bg-red-950/40 dark:text-red-300">
                                    {error}
                                </div>
                            )}

                            <div className="grid grid-cols-2 gap-2">
                                <div>
                                    <label
                                        htmlFor="step1-start-date"
                                        className="mb-1 block text-[11px] font-medium text-slate-500 dark:text-slate-400"
                                    >
                                        Period start
                                    </label>
                                    <input
                                        id="step1-start-date"
                                        type="date"
                                        value={startDate}
                                        disabled={readOnly || isBusy || saving}
                                        onChange={(e) => setStartDate(e.target.value)}
                                        className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-2 font-mono text-xs text-slate-900 focus:border-[#1E7E5F] focus:outline-none disabled:bg-slate-50 disabled:text-slate-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                    />
                                </div>
                                <div>
                                    <label
                                        htmlFor="step1-end-date"
                                        className="mb-1 block text-[11px] font-medium text-slate-500 dark:text-slate-400"
                                    >
                                        Period end
                                    </label>
                                    <input
                                        id="step1-end-date"
                                        type="date"
                                        value={endDate}
                                        disabled={readOnly || isBusy || saving}
                                        onChange={(e) => setEndDate(e.target.value)}
                                        className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-2 font-mono text-xs text-slate-900 focus:border-[#1E7E5F] focus:outline-none disabled:bg-slate-50 disabled:text-slate-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                    />
                                </div>
                            </div>

                            <div>
                                <label
                                    htmlFor="step1-opening-balance"
                                    className="mb-1 block text-[11px] font-medium text-slate-500 dark:text-slate-400"
                                >
                                    Opening balance · {currency}
                                </label>
                                <input
                                    id="step1-opening-balance"
                                    type="text"
                                    inputMode="decimal"
                                    value={openingBalance}
                                    disabled={readOnly || isBusy || saving}
                                    onChange={(e) => setOpeningBalance(e.target.value)}
                                    className="tabular-figures w-full rounded-lg border border-slate-200 bg-white px-3 py-2 font-mono text-xs text-slate-900 focus:border-[#1E7E5F] focus:outline-none disabled:bg-slate-50 disabled:text-slate-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                />
                            </div>

                            <div>
                                <label
                                    htmlFor="step1-ending-balance"
                                    className="mb-1 block text-[11px] font-medium text-slate-500 dark:text-slate-400"
                                >
                                    Statement ending balance · {currency}
                                </label>
                                <input
                                    id="step1-ending-balance"
                                    type="text"
                                    inputMode="decimal"
                                    value={endingBalance}
                                    disabled={readOnly || isBusy || saving}
                                    onChange={(e) => setEndingBalance(e.target.value)}
                                    className="tabular-figures w-full rounded-lg border border-slate-200 bg-white px-3 py-2 font-mono text-xs text-slate-900 focus:border-[#1E7E5F] focus:outline-none disabled:bg-slate-50 disabled:text-slate-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                />
                            </div>
                        </div>

                        {/* Document check */}
                        <div className="space-y-2 border-t border-slate-100 pt-3.5 dark:border-slate-800">
                            <p className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                Document check
                            </p>
                            <ul className="space-y-1.5 text-xs text-slate-600 dark:text-slate-300">
                                <li className="flex items-center gap-2">
                                    <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                    <span>
                                        {pageCount > 0
                                            ? `All ${pageCount} ${pageCount === 1 ? 'page' : 'pages'} available`
                                            : 'No statement document attached yet'}
                                    </span>
                                </li>
                                <li className="flex items-center gap-2">
                                    <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                    <span>{reconciliation.statement_lines.length} statement lines loaded</span>
                                </li>
                                <li className="flex items-center gap-2">
                                    <Check className="h-3.5 w-3.5 shrink-0 text-[#1E7E5F]" />
                                    <span>Currency agrees with bank account ({currency})</span>
                                </li>
                            </ul>
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={onOpenImportCsv}
                                    className="mt-1 inline-flex cursor-pointer items-center gap-1 text-xs font-medium text-slate-600 hover:text-[#1E7E5F] disabled:opacity-50 dark:text-slate-400 dark:hover:text-emerald-300"
                                >
                                    Import statement lines from CSV
                                    <ChevronRight className="h-3.5 w-3.5" />
                                </button>
                            )}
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

            {/* Sticky Footer CTA */}
            <div className="border-t border-slate-200 p-4 dark:border-slate-800">
                <button
                    type="button"
                    data-continue-to-matching
                    disabled={isBusy || saving}
                    onClick={() => void handleContinue()}
                    className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-lg bg-[#1E7E5F] px-4 py-2.5 text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#17654c] disabled:cursor-not-allowed disabled:opacity-50"
                >
                    <span>
                        {saving
                            ? 'Saving…'
                            : isDirty && !readOnly
                              ? 'Save & continue to matching'
                              : 'Continue to matching'}
                    </span>
                    <ArrowRight className="h-3.5 w-3.5" />
                </button>
                {matchedCount > 0 && (
                    <p className="mt-2 text-center text-[11px] text-slate-400 dark:text-slate-500">
                        Your existing {matchedCount} {matchedCount === 1 ? 'match' : 'matches'} will be kept.
                    </p>
                )}
            </div>
        </aside>
    );
}
