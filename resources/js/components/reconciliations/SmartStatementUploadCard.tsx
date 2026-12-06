import { router } from '@inertiajs/react';
import { AlertCircle, ArrowRight, CheckCircle2, FileUp, Loader2, Upload, X } from 'lucide-react';
import { type ChangeEvent, type DragEvent, useMemo, useRef, useState } from 'react';
import { useToast } from '@/components/ui/Toast';
import { getCsrfHeaders } from '@/lib/csrf';
import {
    type FinancialAccountOption,
    type ReconciliationSummary,
    type SmartUploadCommitResult,
    type SmartUploadProbeResult,
    workspacePath,
} from '@/types/books';
import { EDITABLE_DECIMAL_RE, formatEditableDecimal } from './helpers';

interface SmartStatementUploadCardProps {
    slug: string;
    financialAccounts: FinancialAccountOption[];
    reconciliations?: ReconciliationSummary[];
}

const MAX_UPLOAD_BYTES = 15 * 1024 * 1024;
const EMPTY_RECONS: ReconciliationSummary[] = [];

export default function SmartStatementUploadCard({
    slug,
    financialAccounts,
    reconciliations = EMPTY_RECONS,
}: SmartStatementUploadCardProps) {
    const { showToast } = useToast();
    const inputRef = useRef<HTMLInputElement | null>(null);
    const probeSeqRef = useRef(0);
    const probeAbortRef = useRef<AbortController | null>(null);

    const [isDragging, setIsDragging] = useState(false);
    const [file, setFile] = useState<File | null>(null);
    const [probing, setProbing] = useState(false);
    const [committing, setCommitting] = useState(false);
    const [probe, setProbe] = useState<SmartUploadProbeResult | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [isNotStatementError, setIsNotStatementError] = useState(false);

    // Editable fields prefilled from dry-run probe
    const [accountId, setAccountId] = useState('');
    const [startDate, setStartDate] = useState('');
    const [endDate, setEndDate] = useState('');
    const [endingBalance, setEndingBalance] = useState('');
    const [autoMatch, setAutoMatch] = useState(true);
    const [confirmReplaceStatement, setConfirmReplaceStatement] = useState(false);

    const reset = () => {
        probeSeqRef.current += 1;
        probeAbortRef.current?.abort();
        probeAbortRef.current = null;
        setProbing(false);
        setFile(null);
        setProbe(null);
        setError(null);
        setIsNotStatementError(false);
        setAccountId('');
        setStartDate('');
        setEndDate('');
        setEndingBalance('');
        setConfirmReplaceStatement(false);
    };

    const runProbe = async (pickedFile: File) => {
        if (pickedFile.size > MAX_UPLOAD_BYTES) {
            setIsNotStatementError(false);
            setError('Statement file exceeds the 15 MB limit.');
            return;
        }
        probeSeqRef.current += 1;
        const seq = probeSeqRef.current;
        probeAbortRef.current?.abort();
        const controller = new AbortController();
        probeAbortRef.current = controller;

        setFile(pickedFile);
        setProbe(null);
        setError(null);
        setIsNotStatementError(false);
        setAccountId('');
        setStartDate('');
        setEndDate('');
        setEndingBalance('');
        setConfirmReplaceStatement(false);
        setProbing(true);

        try {
            const form = new FormData();
            form.append('file', pickedFile);
            form.append('commit', 'false');

            const res = await fetch(workspacePath(slug, '/reconciliations/smart-upload'), {
                method: 'POST',
                credentials: 'same-origin',
                signal: controller.signal,
                headers: {
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: form,
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { error?: string; message?: string } | null;
                if (seq !== probeSeqRef.current) return;
                if (res.status === 422) {
                    setIsNotStatementError(true);
                    setError(payload?.error || payload?.message || null);
                    return;
                }
                throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
            }
            const data = (await res.json()) as SmartUploadProbeResult;
            if (seq !== probeSeqRef.current) return;
            setProbe(data);
            if (data.confidence === 'none') {
                setAccountId('');
                setStartDate('');
                setEndDate('');
                setEndingBalance('');
            } else {
                setAccountId(
                    data.detected_financial_account_id ??
                        (financialAccounts.length === 1 ? financialAccounts[0].id : ''),
                );
                setStartDate(data.statement_start_date ?? '');
                setEndDate(data.statement_end_date ?? '');
                setEndingBalance(
                    data.statement_ending_balance ? formatEditableDecimal(data.statement_ending_balance) : '',
                );
            }
        } catch (err) {
            if (seq !== probeSeqRef.current || (err instanceof DOMException && err.name === 'AbortError')) {
                return;
            }
            setIsNotStatementError(false);
            setError(err instanceof Error ? err.message : 'Could not inspect statement file.');
        } finally {
            if (seq === probeSeqRef.current) {
                setProbing(false);
            }
        }
    };

    const handleFileChange = (e: ChangeEvent<HTMLInputElement>) => {
        const picked = e.target.files?.[0];
        e.target.value = '';
        if (picked) void runProbe(picked);
    };

    const handleDrop = (e: DragEvent<HTMLDivElement>) => {
        e.preventDefault();
        setIsDragging(false);
        const picked = e.dataTransfer.files?.[0];
        if (picked) void runProbe(picked);
    };

    // Dynamically match any existing reconciliation overlapping the currently selected account & period
    const overlappingRecon = useMemo(() => {
        if (!accountId || !startDate || !endDate || startDate > endDate) return null;
        return (
            reconciliations.find(
                (r) =>
                    r.financial_account_id === accountId &&
                    r.status !== 'cancelled' &&
                    r.statement_start_date <= endDate &&
                    r.statement_end_date >= startDate,
            ) ?? null
        );
    }, [reconciliations, accountId, startDate, endDate]);

    const probeSelectionUnchanged = Boolean(
        probe &&
        accountId === (probe.detected_financial_account_id ?? '') &&
        startDate === (probe.statement_start_date ?? '') &&
        endDate === (probe.statement_end_date ?? ''),
    );

    const effectiveExistingStatus = overlappingRecon
        ? overlappingRecon.status
        : probeSelectionUnchanged
          ? (probe?.existing_reconciliation_status ?? null)
          : null;

    const isCompletedConflict = effectiveExistingStatus === 'completed';
    const isAttachingExisting = effectiveExistingStatus === 'in_progress';
    const willReplaceExistingDocument = Boolean(isAttachingExisting && overlappingRecon?.has_statement_document);

    // Prevent creating a second concurrent open reconciliation for the same account (which would capture a stale opening balance)
    const otherOpenReconForAccount = useMemo(() => {
        if (!accountId || isAttachingExisting || isCompletedConflict) return null;
        return reconciliations.find((r) => r.financial_account_id === accountId && r.status === 'in_progress') ?? null;
    }, [reconciliations, accountId, isAttachingExisting, isCompletedConflict]);

    const trimmedBalance = endingBalance.trim();
    const needsEndingBalance = !isAttachingExisting && !isCompletedConflict && !otherOpenReconForAccount;

    const handleCommit = async () => {
        if (!file || !accountId || !startDate || !endDate) {
            setError('Select an account and statement date range before uploading.');
            return;
        }
        if (startDate > endDate) {
            setError('Statement start date must be on or before end date.');
            return;
        }
        if (isCompletedConflict) {
            setError('This period is already finalized — reopen it first or choose another period.');
            return;
        }
        if (otherOpenReconForAccount) {
            setError(
                `Finish or reopen the open reconciliation (${otherOpenReconForAccount.statement_start_date} – ${otherOpenReconForAccount.statement_end_date}) for this account first so opening balances stay accurate.`,
            );
            return;
        }
        if (willReplaceExistingDocument && !confirmReplaceStatement) {
            setError('Confirm that you want to replace the existing statement file on this reconciliation.');
            return;
        }
        if (needsEndingBalance) {
            if (!trimmedBalance) {
                setError('Statement ending balance is required when creating a new reconciliation.');
                return;
            }
            if (!EDITABLE_DECIMAL_RE.test(trimmedBalance)) {
                setError('Statement ending balance must be a valid decimal amount (up to 8 decimals).');
                return;
            }
        }
        setError(null);
        setCommitting(true);
        try {
            const form = new FormData();
            form.append('file', file);
            form.append('commit', 'true');
            form.append('financial_account_id', accountId);
            form.append('statement_start_date', startDate);
            form.append('statement_end_date', endDate);
            if (!isAttachingExisting && trimmedBalance) {
                form.append('statement_ending_balance', trimmedBalance);
            }
            form.append('auto_match', autoMatch ? 'true' : 'false');

            const res = await fetch(workspacePath(slug, '/reconciliations/smart-upload'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: form,
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { error?: string; message?: string } | null;
                throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
            }
            const result = (await res.json()) as SmartUploadCommitResult;
            if (result.matched_count > 0) {
                showToast(
                    `Statement uploaded · Auto-matched ${result.matched_count} ${
                        result.matched_count === 1 ? 'line' : 'lines'
                    }`,
                    { icon: 'success' },
                );
            } else {
                showToast('Statement uploaded and ready for matching', { icon: 'success' });
            }
            router.visit(result.redirect_url);
        } catch (err) {
            setError(err instanceof Error ? err.message : 'Could not upload statement.');
        } finally {
            setCommitting(false);
        }
    };

    const commitDisabled =
        committing ||
        probing ||
        isCompletedConflict ||
        Boolean(otherOpenReconForAccount) ||
        (willReplaceExistingDocument && !confirmReplaceStatement) ||
        !accountId ||
        !startDate ||
        !endDate ||
        (needsEndingBalance && !trimmedBalance);

    return (
        <div
            data-smart-upload-card
            onDragOver={(e) => {
                e.preventDefault();
                setIsDragging(true);
            }}
            onDragLeave={() => setIsDragging(false)}
            onDrop={handleDrop}
            className={`rounded-2xl border-2 border-dashed bg-[var(--color-app-card)] p-4 shadow-xs transition-colors ${
                isDragging
                    ? 'border-[var(--color-app-header-teal)] bg-teal-50/40 dark:bg-teal-950/20'
                    : 'border-slate-300/80 dark:border-slate-700'
            }`}
        >
            <input
                ref={inputRef}
                type="file"
                accept="application/pdf,image/png,image/jpeg,image/webp,image/svg+xml"
                onChange={handleFileChange}
                className="hidden"
                data-smart-upload-input
            />

            {!file ? (
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex min-w-0 items-center gap-3">
                        <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-teal-50 text-[var(--color-app-header-teal)] dark:bg-teal-950/50 dark:text-teal-300">
                            <FileUp className="h-5 w-5" />
                        </div>
                        <div className="min-w-0">
                            <p className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                Drop a bank statement to auto-detect account &amp; month
                            </p>
                            <p className="text-xs text-slate-500 dark:text-slate-400">
                                Supports PDF, PNG, JPEG, WebP, or SVG (up to 15 MB). Matches account mask, period, and
                                ending balance deterministically.
                            </p>
                        </div>
                    </div>
                    <button
                        type="button"
                        onClick={() => inputRef.current?.click()}
                        className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-2xs hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                    >
                        <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                        Choose statement file
                    </button>
                </div>
            ) : (
                <div className="space-y-3">
                    <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-2">
                            <FileUp className="h-4 w-4 shrink-0 text-[var(--color-app-header-teal)]" />
                            <span className="truncate text-sm font-semibold text-slate-900 dark:text-slate-100">
                                {file.name}
                            </span>
                            {probing && (
                                <span className="inline-flex items-center gap-1 text-xs text-slate-500">
                                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                    Detecting account &amp; period…
                                </span>
                            )}
                            {probe && !probing && (
                                <span
                                    className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                                        probe.confidence === 'high'
                                            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                                            : probe.confidence === 'medium' || probe.confidence === 'none'
                                              ? 'bg-amber-50 text-amber-700 dark:bg-amber-950/50 dark:text-amber-300'
                                              : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300'
                                    }`}
                                >
                                    {probe.confidence === 'none' ? 'Manual entry' : `${probe.confidence} confidence`}
                                </span>
                            )}
                        </div>
                        <button
                            type="button"
                            onClick={reset}
                            aria-label="Cancel smart upload"
                            className="cursor-pointer rounded p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-800"
                        >
                            <X className="h-4 w-4" />
                        </button>
                    </div>

                    {probe && probe.confidence === 'none' && (
                        <div
                            data-smart-upload-unreadable-notice
                            className="flex items-start gap-2 rounded-lg border border-amber-200 bg-amber-50/80 px-3 py-2 text-xs text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200"
                        >
                            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
                            <div className="space-y-0.5">
                                <p className="font-medium">
                                    We couldn&apos;t read this file automatically. Pick the account, month, and ending
                                    balance below.
                                </p>
                                {probe.reasons.length > 0 && (
                                    <p className="text-[11px] text-amber-800/80 dark:text-amber-300/80">
                                        {probe.reasons.join(' ')}
                                    </p>
                                )}
                            </div>
                        </div>
                    )}

                    {probe && probe.confidence !== 'none' && probe.reasons.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1.5">
                            {probe.reasons.map((reason) => (
                                <span
                                    key={reason}
                                    className="inline-flex items-center gap-1 rounded-md bg-slate-100 px-2 py-0.5 text-[11px] text-slate-600 dark:bg-slate-800 dark:text-slate-300"
                                >
                                    <CheckCircle2 className="h-3 w-3 text-emerald-600 dark:text-emerald-400" />
                                    {reason}
                                </span>
                            ))}
                        </div>
                    )}

                    {probe && (
                        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    Account *
                                </label>
                                <select
                                    value={accountId}
                                    onChange={(e) => {
                                        setAccountId(e.target.value);
                                        setConfirmReplaceStatement(false);
                                    }}
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                >
                                    <option value="">Select account…</option>
                                    {financialAccounts.map((fa) => (
                                        <option key={fa.id} value={fa.id}>
                                            {fa.name}
                                            {fa.account_mask ? ` (•••• ${fa.account_mask})` : ''}
                                        </option>
                                    ))}
                                </select>
                            </div>
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    Start date *
                                </label>
                                <input
                                    type="date"
                                    value={startDate}
                                    onChange={(e) => {
                                        setStartDate(e.target.value);
                                        setConfirmReplaceStatement(false);
                                    }}
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    End date *
                                </label>
                                <input
                                    type="date"
                                    value={endDate}
                                    onChange={(e) => {
                                        setEndDate(e.target.value);
                                        setConfirmReplaceStatement(false);
                                    }}
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    {isAttachingExisting ? 'Ending balance (existing session)' : 'Ending balance *'}
                                </label>
                                <input
                                    type="text"
                                    inputMode="decimal"
                                    disabled={isAttachingExisting}
                                    placeholder={isAttachingExisting ? 'Kept from open session' : 'e.g. 954520.00'}
                                    value={
                                        isAttachingExisting && overlappingRecon
                                            ? formatEditableDecimal(overlappingRecon.statement_ending_balance)
                                            : endingBalance
                                    }
                                    onChange={(e) => setEndingBalance(e.target.value)}
                                    className="tabular-figures w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-mono text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none disabled:cursor-not-allowed disabled:bg-slate-50 disabled:text-slate-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100 dark:disabled:bg-slate-800/60 dark:disabled:text-slate-400"
                                />
                            </div>
                        </div>
                    )}

                    {probe && willReplaceExistingDocument && overlappingRecon && (
                        <div className="rounded-lg border border-amber-200 bg-amber-50/80 px-3 py-2 text-xs text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200">
                            <p className="font-medium">
                                The open reconciliation ({overlappingRecon.statement_start_date} –{' '}
                                {overlappingRecon.statement_end_date}) already has a statement attached.
                            </p>
                            <label className="mt-1.5 inline-flex cursor-pointer items-center gap-1.5 font-semibold">
                                <input
                                    type="checkbox"
                                    checked={confirmReplaceStatement}
                                    onChange={(e) => setConfirmReplaceStatement(e.target.checked)}
                                    className="rounded border-amber-400 text-amber-600 focus:ring-amber-500"
                                />
                                Replace the existing statement file on this reconciliation
                            </label>
                        </div>
                    )}

                    {probe && otherOpenReconForAccount && (
                        <div className="rounded-lg border border-amber-200 bg-amber-50/80 px-3 py-2 text-xs text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200">
                            This account already has an in-progress reconciliation (
                            {otherOpenReconForAccount.statement_start_date} –{' '}
                            {otherOpenReconForAccount.statement_end_date}). Finalize it before starting a later month so
                            opening balances stay accurate.
                        </div>
                    )}

                    {probe && (
                        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                            <div className="flex flex-wrap items-center gap-3">
                                <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-slate-600 dark:text-slate-300">
                                    <input
                                        type="checkbox"
                                        checked={autoMatch}
                                        onChange={(e) => setAutoMatch(e.target.checked)}
                                        className="rounded border-slate-300 text-[var(--color-app-header-teal)] focus:ring-[var(--color-app-header-teal)]"
                                    />
                                    Auto-match exact suggestions on upload
                                </label>
                                {isCompletedConflict && (
                                    <span className="text-xs font-medium text-rose-600 dark:text-rose-400">
                                        This period is already finalized — reopen it first or choose another period.
                                    </span>
                                )}
                                {isAttachingExisting && !willReplaceExistingDocument && (
                                    <span className="text-xs font-medium text-amber-700 dark:text-amber-300">
                                        Will attach to the existing in-progress reconciliation (edit balances in Step
                                        1).
                                    </span>
                                )}
                            </div>
                            <button
                                type="button"
                                disabled={commitDisabled}
                                onClick={() => void handleCommit()}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-xs hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                            >
                                {committing ? (
                                    <>
                                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                        Uploading…
                                    </>
                                ) : (
                                    <>
                                        {willReplaceExistingDocument
                                            ? 'Replace statement & auto-match'
                                            : autoMatch
                                              ? 'Upload & auto-match'
                                              : 'Upload statement'}
                                        <ArrowRight className="h-3.5 w-3.5" />
                                    </>
                                )}
                            </button>
                        </div>
                    )}
                </div>
            )}

            {isNotStatementError && (
                <div
                    data-smart-upload-not-statement
                    className="mt-2.5 flex flex-wrap items-center justify-between gap-2.5 rounded-lg border border-rose-200 bg-rose-50 px-3 py-2.5 text-xs text-rose-800 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-200"
                >
                    <div className="flex min-w-0 items-start gap-2">
                        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-600 dark:text-rose-400" />
                        <div className="min-w-0 space-y-0.5">
                            <p className="font-semibold text-rose-900 dark:text-rose-100">
                                This doesn&apos;t look like a bank statement
                            </p>
                            {error && <p className="text-[11px] text-rose-700/90 dark:text-rose-300/90">{error}</p>}
                        </div>
                    </div>
                    <button
                        type="button"
                        onClick={() => inputRef.current?.click()}
                        className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border border-rose-300 bg-white px-3 py-1.5 text-xs font-semibold text-rose-700 shadow-2xs hover:bg-rose-50 dark:border-rose-800 dark:bg-slate-900 dark:text-rose-200 dark:hover:bg-rose-950/60"
                    >
                        <Upload className="h-3.5 w-3.5" />
                        Choose another file
                    </button>
                </div>
            )}

            {error && !isNotStatementError && (
                <div className="mt-2.5 flex items-center gap-1.5 rounded-lg border border-rose-200 bg-rose-50 px-3 py-1.5 text-xs font-medium text-rose-700 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
                    <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                    {error}
                </div>
            )}
        </div>
    );
}
