import { router } from '@inertiajs/react';
import { AlertCircle, ArrowRight, CheckCircle2, FileUp, Loader2, Upload, X } from 'lucide-react';
import { type ChangeEvent, type DragEvent, useRef, useState } from 'react';
import { useToast } from '@/components/ui/Toast';
import { getCsrfHeaders } from '@/lib/csrf';
import {
    type FinancialAccountOption,
    type SmartUploadCommitResult,
    type SmartUploadProbeResult,
    workspacePath,
} from '@/types/books';

interface SmartStatementUploadCardProps {
    slug: string;
    financialAccounts: FinancialAccountOption[];
}

const MAX_UPLOAD_BYTES = 15 * 1024 * 1024;
const DECIMAL_RE = /^-?\d+(?:\.\d{1,8})?$/;

export default function SmartStatementUploadCard({ slug, financialAccounts }: SmartStatementUploadCardProps) {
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

    // Editable fields prefilled from dry-run probe
    const [accountId, setAccountId] = useState('');
    const [startDate, setStartDate] = useState('');
    const [endDate, setEndDate] = useState('');
    const [endingBalance, setEndingBalance] = useState('');
    const [autoMatch, setAutoMatch] = useState(true);

    const reset = () => {
        probeSeqRef.current += 1;
        probeAbortRef.current?.abort();
        probeAbortRef.current = null;
        setProbing(false);
        setFile(null);
        setProbe(null);
        setError(null);
        setAccountId('');
        setStartDate('');
        setEndDate('');
        setEndingBalance('');
    };

    const runProbe = async (pickedFile: File) => {
        if (pickedFile.size > MAX_UPLOAD_BYTES) {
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
                throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
            }
            const data = (await res.json()) as SmartUploadProbeResult;
            if (seq !== probeSeqRef.current) return;
            setProbe(data);
            setAccountId(data.detected_financial_account_id ?? financialAccounts[0]?.id ?? '');
            setStartDate(data.statement_start_date ?? '');
            setEndDate(data.statement_end_date ?? '');
            setEndingBalance(data.statement_ending_balance ?? '');
        } catch (err) {
            if (seq !== probeSeqRef.current || (err instanceof DOMException && err.name === 'AbortError')) {
                return;
            }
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

    const handleCommit = async () => {
        if (!file || !accountId || !startDate || !endDate) {
            setError('Select an account and statement date range before uploading.');
            return;
        }
        if (startDate > endDate) {
            setError('Statement start date must be on or before end date.');
            return;
        }
        const trimmedBalance = endingBalance.trim();
        if (trimmedBalance && !DECIMAL_RE.test(trimmedBalance)) {
            setError('Statement ending balance must be a valid decimal amount.');
            return;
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
            if (trimmedBalance) {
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

    const isCompletedConflict = probe?.existing_reconciliation_status === 'completed';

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
                                            : probe.confidence === 'medium'
                                              ? 'bg-amber-50 text-amber-700 dark:bg-amber-950/50 dark:text-amber-300'
                                              : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300'
                                    }`}
                                >
                                    {probe.confidence} confidence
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

                    {probe && probe.reasons.length > 0 && (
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
                                    Account
                                </label>
                                <select
                                    value={accountId}
                                    onChange={(e) => setAccountId(e.target.value)}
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
                                    Start date
                                </label>
                                <input
                                    type="date"
                                    value={startDate}
                                    onChange={(e) => setStartDate(e.target.value)}
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    End date
                                </label>
                                <input
                                    type="date"
                                    value={endDate}
                                    onChange={(e) => setEndDate(e.target.value)}
                                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>
                            <div>
                                <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                    Ending balance
                                </label>
                                <input
                                    type="text"
                                    inputMode="decimal"
                                    placeholder="Optional"
                                    value={endingBalance}
                                    onChange={(e) => setEndingBalance(e.target.value)}
                                    className="tabular-figures w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-mono text-xs text-slate-800 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>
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
                                {probe.existing_reconciliation_id && (
                                    <span
                                        className={`text-xs font-medium ${
                                            isCompletedConflict
                                                ? 'text-rose-600 dark:text-rose-400'
                                                : 'text-amber-700 dark:text-amber-300'
                                        }`}
                                    >
                                        {isCompletedConflict
                                            ? 'This period is already finalized — reopen it first or choose another period.'
                                            : 'Will attach to the existing in-progress reconciliation for this period.'}
                                    </span>
                                )}
                            </div>
                            <button
                                type="button"
                                disabled={
                                    committing || probing || isCompletedConflict || !accountId || !startDate || !endDate
                                }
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
                                        {autoMatch ? 'Upload & auto-match' : 'Upload statement'}
                                        <ArrowRight className="h-3.5 w-3.5" />
                                    </>
                                )}
                            </button>
                        </div>
                    )}
                </div>
            )}

            {error && (
                <div className="mt-2.5 flex items-center gap-1.5 rounded-lg border border-rose-200 bg-rose-50 px-3 py-1.5 text-xs font-medium text-rose-700 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
                    <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                    {error}
                </div>
            )}
        </div>
    );
}
