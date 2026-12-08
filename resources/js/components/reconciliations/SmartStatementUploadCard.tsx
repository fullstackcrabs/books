import { router } from '@inertiajs/react';
import { AlertCircle, ArrowRight, CheckCircle2, FileUp, Loader2, RefreshCw, Upload, X } from 'lucide-react';
import { type ChangeEvent, type DragEvent, useEffect, useMemo, useRef, useState } from 'react';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { useToast } from '@/components/ui/Toast';
import { getCsrfHeaders, getJsonHeaders } from '@/lib/csrf';
import {
    type FinancialAccountOption,
    type ReconciliationSummary,
    type SmartUploadCommitResult,
    type SmartUploadProbeResult,
    type StatementExtraction,
    type StatementExtractionResponse,
    workspacePath,
} from '@/types/books';
import { EDITABLE_DECIMAL_RE, formatEditableDecimal } from './helpers';

interface SmartStatementUploadCardProps {
    slug: string;
    financialAccounts: FinancialAccountOption[];
    reconciliations?: ReconciliationSummary[];
}

const MAX_UPLOAD_BYTES = 15 * 1024 * 1024;
const EXTRACTION_POLL_INTERVAL_MS = 1500;
const EXTRACTION_POLL_TIMEOUT_MS = 300_000;
const EMPTY_RECONS: ReconciliationSummary[] = [];

type SmartUploadErrorKind = 'not-statement' | 'pdf-runtime' | 'generic';

function classifyProbeError(message: string): SmartUploadErrorKind {
    const lower = message.toLowerCase();
    if (lower.includes('does not appear to be a bank statement')) return 'not-statement';
    if (lower.startsWith('pdf runtime unavailable:') || lower.startsWith('pdf runtime unsupported:')) {
        return 'pdf-runtime';
    }
    return 'generic';
}

function uploadErrorTitle(kind: SmartUploadErrorKind): string {
    switch (kind) {
        case 'not-statement':
            return "This doesn't look like a bank statement";
        case 'pdf-runtime':
            return 'PDF extraction is unavailable right now';
        case 'generic':
            return "This file couldn't be processed";
    }
}

function formatCompactPeriod(start: string, end: string): string {
    const startDate = new Date(`${start}T00:00:00Z`);
    const endDate = new Date(`${end}T00:00:00Z`);
    if (Number.isNaN(startDate.getTime()) || Number.isNaN(endDate.getTime())) return `${start} – ${end}`;
    const month = new Intl.DateTimeFormat('en-US', { month: 'short', timeZone: 'UTC' });
    const day = (date: Date) => date.getUTCDate();
    const year = endDate.getUTCFullYear();
    if (startDate.getUTCFullYear() === endDate.getUTCFullYear() && startDate.getUTCMonth() === endDate.getUTCMonth()) {
        return `${month.format(startDate)} ${day(startDate)}–${day(endDate)}, ${year}`;
    }
    if (startDate.getUTCFullYear() === endDate.getUTCFullYear()) {
        return `${month.format(startDate)} ${day(startDate)} – ${month.format(endDate)} ${day(endDate)}, ${year}`;
    }
    return `${month.format(startDate)} ${day(startDate)}, ${startDate.getUTCFullYear()} – ${month.format(endDate)} ${day(endDate)}, ${year}`;
}

function formatExtractionLineConfidence(confidence: number): string {
    const percent = confidence <= 1 ? confidence * 100 : confidence;
    return `${Math.round(percent)}%`;
}

export default function SmartStatementUploadCard({
    slug,
    financialAccounts,
    reconciliations = EMPTY_RECONS,
}: SmartStatementUploadCardProps) {
    const { showToast } = useToast();
    const inputRef = useRef<HTMLInputElement | null>(null);
    const accountSelectRef = useRef<HTMLSelectElement | null>(null);
    const probeSeqRef = useRef(0);
    const probeAbortRef = useRef<AbortController | null>(null);
    const probeInFlightRef = useRef(false);
    const extractionSeqRef = useRef(0);
    const extractionTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const extractionAbortRef = useRef<AbortController | null>(null);
    const manualFallbackRef = useRef(false);

    const [isDragging, setIsDragging] = useState(false);
    const [file, setFile] = useState<File | null>(null);
    const [probing, setProbing] = useState(false);
    const [committing, setCommitting] = useState(false);
    const [probe, setProbe] = useState<SmartUploadProbeResult | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [probeErrorKind, setProbeErrorKind] = useState<SmartUploadErrorKind | null>(null);
    const [pdfRuntimeManualMessage, setPdfRuntimeManualMessage] = useState<string | null>(null);
    const [extractionState, setExtractionState] = useState<StatementExtractionResponse | null>(null);
    const [extractionPolling, setExtractionPolling] = useState(false);
    const [extractionTimedOut, setExtractionTimedOut] = useState(false);
    const [extractionError, setExtractionError] = useState<string | null>(null);
    const [manualFallback, setManualFallbackState] = useState(false);
    const [acknowledgeRejected, setAcknowledgeRejected] = useState(false);
    const [reReadPending, setReReadPending] = useState(false);
    const [reReadConfirmOpen, setReReadConfirmOpen] = useState(false);

    const setManualFallback = (value: boolean) => {
        manualFallbackRef.current = value;
        setManualFallbackState(value);
    };

    // Editable fields prefilled from dry-run probe
    const [accountId, setAccountId] = useState('');
    const [startDate, setStartDate] = useState('');
    const [endDate, setEndDate] = useState('');
    const [endingBalance, setEndingBalance] = useState('');
    const [autoMatch, setAutoMatch] = useState(true);
    const [confirmReplaceStatement, setConfirmReplaceStatement] = useState(false);

    useEffect(() => {
        return () => {
            probeSeqRef.current += 1;
            probeAbortRef.current?.abort();
            extractionSeqRef.current += 1;
            if (extractionTimerRef.current) clearTimeout(extractionTimerRef.current);
            extractionAbortRef.current?.abort();
        };
    }, []);

    const cancelExtractionPolling = () => {
        extractionSeqRef.current += 1;
        if (extractionTimerRef.current) {
            clearTimeout(extractionTimerRef.current);
            extractionTimerRef.current = null;
        }
        extractionAbortRef.current?.abort();
        extractionAbortRef.current = null;
    };

    const stopExtractionPolling = () => {
        cancelExtractionPolling();
        setExtractionPolling(false);
    };

    const clearExtractionState = () => {
        stopExtractionPolling();
        setExtractionState(null);
        setExtractionTimedOut(false);
        setExtractionError(null);
        setManualFallback(false);
        setAcknowledgeRejected(false);
    };

    const applyExtractionPrefill = (extraction: StatementExtraction, baseProbe: SmartUploadProbeResult) => {
        setAccountId(
            extraction.account.financial_account_id ??
                baseProbe.detected_financial_account_id ??
                (financialAccounts.length === 1 ? financialAccounts[0].id : ''),
        );
        setStartDate(extraction.period.start ?? baseProbe.statement_start_date ?? '');
        setEndDate(extraction.period.end ?? baseProbe.statement_end_date ?? '');
        setEndingBalance(
            formatEditableDecimal(extraction.balances.closing ?? baseProbe.statement_ending_balance ?? ''),
        );
    };

    const startExtractionPolling = (extractionId: string, baseProbe: SmartUploadProbeResult) => {
        cancelExtractionPolling();
        extractionSeqRef.current += 1;
        const seq = extractionSeqRef.current;
        const controller = new AbortController();
        extractionAbortRef.current = controller;
        const startedAt = Date.now();
        setExtractionPolling(true);
        setExtractionTimedOut(false);
        setExtractionError(null);

        const tick = async () => {
            if (seq !== extractionSeqRef.current) return;
            if (Date.now() - startedAt >= EXTRACTION_POLL_TIMEOUT_MS) {
                setExtractionPolling(false);
                setExtractionTimedOut(true);
                return;
            }
            try {
                const res = await fetch(workspacePath(slug, `/reconciliations/extractions/${extractionId}`), {
                    credentials: 'same-origin',
                    signal: controller.signal,
                    headers: { Accept: 'application/json' },
                });
                if (seq !== extractionSeqRef.current) return;
                if (!res.ok) {
                    const payload = (await res.json().catch(() => null)) as { error?: string; message?: string } | null;
                    throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
                }
                const data = (await res.json()) as StatementExtractionResponse;
                if (seq !== extractionSeqRef.current) return;
                setExtractionState(data);
                if (data.status === 'processing') {
                    extractionTimerRef.current = setTimeout(() => void tick(), EXTRACTION_POLL_INTERVAL_MS);
                } else {
                    setExtractionPolling(false);
                    extractionAbortRef.current = null;
                    if (data.status === 'completed' && data.extraction && !manualFallbackRef.current) {
                        applyExtractionPrefill(data.extraction, baseProbe);
                    }
                }
            } catch (err) {
                if (seq !== extractionSeqRef.current || (err instanceof DOMException && err.name === 'AbortError')) {
                    return;
                }
                setExtractionPolling(false);
                setExtractionError(err instanceof Error ? err.message : 'Could not read statement extraction status.');
            }
        };

        void tick();
    };

    const reset = () => {
        probeSeqRef.current += 1;
        probeAbortRef.current?.abort();
        probeAbortRef.current = null;
        probeInFlightRef.current = false;
        setProbing(false);
        setReReadPending(false);
        setReReadConfirmOpen(false);
        clearExtractionState();
        setFile(null);
        setProbe(null);
        setError(null);
        setProbeErrorKind(null);
        setPdfRuntimeManualMessage(null);
        setAccountId('');
        setStartDate('');
        setEndDate('');
        setEndingBalance('');
        setConfirmReplaceStatement(false);
    };

    const runProbe = async (
        pickedFile: File,
        options: { forceReRead?: boolean; preserveCurrentReview?: boolean } = {},
    ) => {
        if (pickedFile.size > MAX_UPLOAD_BYTES) {
            setProbeErrorKind(null);
            setPdfRuntimeManualMessage(null);
            setError('Statement file exceeds the 15 MB limit.');
            return;
        }
        const forceReRead = options.forceReRead === true;
        const preserveCurrentReview = options.preserveCurrentReview === true;
        probeSeqRef.current += 1;
        const seq = probeSeqRef.current;
        probeAbortRef.current?.abort();
        const controller = new AbortController();
        probeAbortRef.current = controller;
        probeInFlightRef.current = true;

        setFile(pickedFile);
        if (!preserveCurrentReview) {
            setProbe(null);
            clearExtractionState();
        }
        setError(null);
        setProbeErrorKind(null);
        setPdfRuntimeManualMessage(null);
        if (!preserveCurrentReview) {
            setAccountId('');
            setStartDate('');
            setEndDate('');
            setEndingBalance('');
            setConfirmReplaceStatement(false);
        }
        setReReadPending(forceReRead);
        setProbing(true);

        try {
            const form = new FormData();
            form.append('file', pickedFile);
            form.append('commit', 'false');
            if (forceReRead) {
                form.append('force_re_read', 'true');
            }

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
                    setProbeErrorKind(classifyProbeError(payload?.error || payload?.message || ''));
                    setError(payload?.error || payload?.message || null);
                    return;
                }
                throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
            }
            const data = (await res.json()) as SmartUploadProbeResult;
            if (seq !== probeSeqRef.current) return;
            if (preserveCurrentReview) {
                clearExtractionState();
                setAccountId('');
                setStartDate('');
                setEndDate('');
                setEndingBalance('');
                setConfirmReplaceStatement(false);
            }
            setProbe(data);
            if (data.extraction_id) {
                const initialExtraction: StatementExtractionResponse = {
                    extraction_id: data.extraction_id,
                    status: data.extraction?.status ?? 'processing',
                    reconciliation_id: null,
                    extraction: data.extraction,
                };
                setExtractionState(initialExtraction);
                if (initialExtraction.status === 'processing') {
                    startExtractionPolling(data.extraction_id, data);
                } else if (initialExtraction.status === 'completed' && data.extraction) {
                    applyExtractionPrefill(data.extraction, data);
                }
            } else if (data.confidence === 'none') {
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
            setProbeErrorKind(null);
            setPdfRuntimeManualMessage(null);
            setError(err instanceof Error ? err.message : 'Could not inspect statement file.');
        } finally {
            if (seq === probeSeqRef.current) {
                probeInFlightRef.current = false;
                setProbing(false);
                setReReadPending(false);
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

    const extractionStatus = extractionState?.status ?? null;
    const extractionDetail = extractionState?.extraction ?? null;
    const extractionFlaggedLineCount = extractionDetail?.lines.filter((line) => line.flags.length > 0).length ?? 0;
    const hasExtraction = Boolean(extractionState?.extraction_id);
    const extractionReused = Boolean(probe?.extraction_reused && extractionState?.extraction_id);
    const canReReadCachedExtraction = extractionReused && extractionStatus === 'completed' && Boolean(file);
    const useExtractionCommit =
        extractionStatus === 'completed' && !manualFallback && Boolean(extractionState?.extraction_id);
    const canUseLegacyCommit =
        !hasExtraction ||
        extractionStatus === 'failed' ||
        manualFallback ||
        (extractionStatus === 'rejected' && acknowledgeRejected);
    const extractionBlockingCommit = hasExtraction && !useExtractionCommit && !canUseLegacyCommit;
    const showReviewForm = Boolean(probe && (useExtractionCommit || canUseLegacyCommit));
    const probeChipLabel =
        manualFallback || extractionStatus === 'failed' || (extractionStatus === 'rejected' && acknowledgeRejected)
            ? 'Manual entry'
            : extractionStatus === 'processing'
              ? extractionTimedOut
                  ? 'Reading paused'
                  : extractionError
                    ? 'Status unknown'
                    : 'Reading statement'
              : extractionStatus === 'completed'
                ? 'Extraction ready'
                : extractionStatus === 'rejected'
                  ? 'Rejected'
                  : probe?.confidence === 'none'
                    ? 'Manual entry'
                    : probe
                      ? `${probe.confidence} confidence`
                      : '';
    const probeChipClass =
        extractionStatus === 'completed'
            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
            : extractionStatus === 'processing'
              ? 'bg-teal-50 text-teal-700 dark:bg-teal-950/50 dark:text-teal-300'
              : extractionStatus === 'rejected'
                ? 'bg-rose-50 text-rose-700 dark:bg-rose-950/50 dark:text-rose-300'
                : probe?.confidence === 'high'
                  ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                  : probe?.confidence === 'medium' || probe?.confidence === 'none' || extractionStatus === 'failed'
                    ? 'bg-amber-50 text-amber-700 dark:bg-amber-950/50 dark:text-amber-300'
                    : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300';

    const extractionLiveMessage = !probe
        ? ''
        : extractionStatus === 'processing'
          ? manualFallback
              ? 'Manual entry selected. Extraction is still being checked in the background.'
              : extractionTimedOut
                ? 'Statement extraction is taking longer than expected.'
                : extractionError
                  ? 'Statement extraction status could not be checked.'
                  : 'Statement extraction is in progress.'
          : extractionStatus === 'completed'
            ? manualFallback
                ? 'Statement extraction completed. Manual entry remains selected.'
                : 'Statement extraction completed and is ready for review.'
            : extractionStatus === 'rejected'
              ? manualFallback
                  ? 'Statement extraction was rejected. Manual entry remains selected.'
                  : 'Statement extraction rejected this file.'
              : extractionStatus === 'failed'
                ? 'Statement extraction failed. Manual entry is available.'
                : !hasExtraction
                  ? 'Automatic extraction is unavailable. Manual entry is available.'
                  : '';
    const extractionAccessibleMessage =
        extractionReused && extractionLiveMessage
            ? `${extractionLiveMessage} Reusing the saved extraction for this exact file; no new AI call was made.`
            : extractionLiveMessage;

    const manualFallbackDetail =
        extractionStatus === 'processing'
            ? 'Automatic extraction is still being checked in the background, but it will not be used.'
            : extractionStatus === 'completed'
              ? 'Automatic extraction completed, but manual entry remains selected and extracted lines will not be used.'
              : extractionStatus === 'rejected'
                ? 'Automatic extraction later rejected this file. Manual entry remains available and selected.'
                : extractionStatus === 'failed'
                  ? 'Automatic extraction failed. Enter the statement details manually.'
                  : 'Automatic extraction is unavailable. Enter the statement details manually.';

    useEffect(() => {
        if (manualFallback && showReviewForm) {
            accountSelectRef.current?.focus();
        }
    }, [manualFallback, showReviewForm]);

    const confirmReRead = () => {
        setReReadConfirmOpen(false);
        if (!file || probing || probeInFlightRef.current) return;
        void runProbe(file, { forceReRead: true, preserveCurrentReview: true });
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
        if (extractionBlockingCommit) {
            setError(
                extractionStatus === 'rejected'
                    ? 'Acknowledge the extraction rejection before entering this statement manually.'
                    : 'Wait for statement reading to finish, retry its status, or choose manual entry.',
            );
            return;
        }
        setError(null);
        setCommitting(true);
        try {
            let res: Response;
            if (useExtractionCommit && extractionState?.extraction_id) {
                res = await fetch(workspacePath(slug, '/reconciliations/smart-upload'), {
                    method: 'POST',
                    credentials: 'same-origin',
                    headers: getJsonHeaders(),
                    body: JSON.stringify({
                        commit: true,
                        extraction_id: extractionState.extraction_id,
                        financial_account_id: accountId,
                        statement_start_date: startDate,
                        statement_end_date: endDate,
                        ...(!isAttachingExisting && trimmedBalance ? { statement_ending_balance: trimmedBalance } : {}),
                        auto_match: autoMatch,
                    }),
                });
            } else {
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

                res = await fetch(workspacePath(slug, '/reconciliations/smart-upload'), {
                    method: 'POST',
                    credentials: 'same-origin',
                    headers: {
                        Accept: 'application/json',
                        ...getCsrfHeaders(),
                    },
                    body: form,
                });
            }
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

    const startPdfRuntimeManualFallback = () => {
        clearExtractionState();
        setProbe({
            extraction_id: null,
            extraction: null,
            detected_financial_account_id: null,
            detected_financial_account_name: null,
            detected_year: null,
            detected_month: null,
            statement_start_date: null,
            statement_end_date: null,
            statement_ending_balance: null,
            existing_reconciliation_id: null,
            existing_reconciliation_status: null,
            extraction_reused: false,
            confidence: 'none',
            reasons: [],
        });
        setProbeErrorKind(null);
        setPdfRuntimeManualMessage(error);
        setError(null);
        setManualFallback(true);
        setAccountId('');
        setStartDate('');
        setEndDate('');
        setEndingBalance('');
        setConfirmReplaceStatement(false);
    };

    const commitDisabled =
        committing ||
        probing ||
        extractionBlockingCommit ||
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
                                Supports PDF, PNG, JPEG, WebP, or SVG (up to 15 MB). Matches account, period, and
                                balance where possible; readable PDF, PNG, and JPEG statements can also be extracted
                                automatically when vision extraction is available. WebP and SVG remain manual entry.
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
                                    className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${probeChipClass}`}
                                >
                                    {probeChipLabel}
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

                    <div role="status" aria-live="polite" className="sr-only" data-smart-upload-live-status>
                        {extractionAccessibleMessage}
                    </div>

                    {probe && extractionStatus === 'processing' && !manualFallback && (
                        <div
                            data-smart-upload-extraction-progress
                            className="rounded-xl border border-teal-200 bg-teal-50/70 px-3 py-2.5 text-xs text-teal-950 dark:border-teal-900/60 dark:bg-teal-950/30 dark:text-teal-100"
                        >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                                <div className="flex min-w-0 items-start gap-2">
                                    {extractionTimedOut || extractionError || !extractionPolling ? (
                                        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                                    ) : (
                                        <Loader2 className="mt-0.5 h-4 w-4 shrink-0 animate-spin text-[var(--color-app-header-teal)]" />
                                    )}
                                    <div className="min-w-0 space-y-0.5" role="status" aria-live="polite">
                                        <p className="font-semibold">
                                            {extractionTimedOut
                                                ? 'Statement reading is taking longer than expected'
                                                : extractionError
                                                  ? 'Could not check the statement reading status'
                                                  : 'Reading statement pages…'}
                                        </p>
                                        <p className="text-[11px] text-teal-900/75 dark:text-teal-200/75">
                                            {extractionError
                                                ? extractionError
                                                : extractionTimedOut
                                                  ? 'Check the status again, or stop waiting and enter the statement details manually.'
                                                  : `Keep this page open. The extracted account, period, balance, and ${extractionDetail?.pages.length ?? 0} page${(extractionDetail?.pages.length ?? 0) === 1 ? '' : 's'} will be prefilled for your review.`}
                                        </p>
                                        {extractionReused && (
                                            <p
                                                data-extraction-cache-disclosure
                                                className="text-[10px] font-medium text-teal-900/80 dark:text-teal-200/80"
                                            >
                                                This exact file already has an extraction in progress. Reusing it — no
                                                new AI call was made.
                                            </p>
                                        )}
                                    </div>
                                </div>
                                <div className="flex shrink-0 flex-wrap items-center gap-2">
                                    {(extractionTimedOut || extractionError) && (
                                        <button
                                            type="button"
                                            onClick={() => {
                                                if (extractionState?.extraction_id) {
                                                    startExtractionPolling(extractionState.extraction_id, probe);
                                                }
                                            }}
                                            className="cursor-pointer rounded-lg border border-teal-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-teal-800 hover:bg-teal-50 dark:border-teal-800 dark:bg-slate-900 dark:text-teal-200 dark:hover:bg-teal-950/50"
                                        >
                                            Check status again
                                        </button>
                                    )}
                                    <button
                                        type="button"
                                        onClick={() => setManualFallback(true)}
                                        className="cursor-pointer rounded-lg border border-slate-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                                    >
                                        Skip extraction and enter manually
                                    </button>
                                </div>
                            </div>
                        </div>
                    )}

                    {probe && manualFallback && hasExtraction && (
                        <div
                            data-smart-upload-manual-entry-selected
                            className="flex flex-wrap items-start justify-between gap-3 rounded-xl border border-slate-300 bg-slate-50 px-3 py-2.5 text-xs text-slate-800 dark:border-slate-700 dark:bg-slate-900/70 dark:text-slate-200"
                        >
                            <div className="flex min-w-0 items-start gap-2">
                                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-slate-500 dark:text-slate-400" />
                                <div className="min-w-0 space-y-0.5">
                                    <p className="font-semibold">Manual entry selected — extraction will not be used</p>
                                    <p className="text-[11px] text-slate-600 dark:text-slate-400">
                                        {manualFallbackDetail} The original file will use the standard upload path.
                                    </p>
                                    {extractionReused &&
                                        (extractionStatus === 'processing' || extractionStatus === 'completed') && (
                                            <p
                                                data-extraction-cache-disclosure
                                                className="text-[10px] font-medium text-slate-600 dark:text-slate-400"
                                            >
                                                {extractionStatus === 'processing'
                                                    ? 'This exact file already has an extraction in progress. Reusing it — no new AI call was made.'
                                                    : 'The extraction is a saved read of this exact file — no new AI call was made.'}
                                            </p>
                                        )}
                                </div>
                            </div>
                            {extractionStatus === 'completed' && (
                                <button
                                    type="button"
                                    onClick={() => {
                                        setManualFallback(false);
                                        if (extractionState?.extraction) {
                                            applyExtractionPrefill(extractionState.extraction, probe);
                                        }
                                    }}
                                    className="shrink-0 cursor-pointer rounded-lg border border-emerald-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-emerald-800 hover:bg-emerald-50 dark:border-emerald-800 dark:bg-slate-900 dark:text-emerald-200 dark:hover:bg-emerald-950/50"
                                >
                                    Review extraction instead
                                </button>
                            )}
                        </div>
                    )}

                    {probe && useExtractionCommit && extractionDetail && (
                        <section
                            data-smart-upload-extraction-review
                            aria-label="Extracted statement review"
                            className="rounded-xl border border-emerald-200 bg-emerald-50/70 px-3 py-2.5 text-xs text-emerald-950 dark:border-emerald-900/60 dark:bg-emerald-950/25 dark:text-emerald-100"
                        >
                            <div className="flex flex-wrap items-center justify-between gap-2">
                                <div className="min-w-0 flex-1">
                                    <p className="font-semibold">Statement read — review before confirming</p>
                                    <p className="text-[11px] text-emerald-900/70 dark:text-emerald-200/70">
                                        Nothing is imported until you confirm below.
                                    </p>
                                    {extractionDetail.model && (
                                        <p
                                            data-extraction-model-attribution
                                            className="mt-0.5 wrap-anywhere text-[10px] font-medium text-emerald-900/80 dark:text-emerald-200/80"
                                        >
                                            Read by {extractionDetail.model}
                                        </p>
                                    )}
                                    {extractionReused && (
                                        <p
                                            data-extraction-cache-disclosure
                                            className="mt-0.5 wrap-anywhere text-[10px] font-medium text-emerald-900/75 dark:text-emerald-200/75"
                                        >
                                            Using the saved read of this exact file — no new AI call was made.
                                        </p>
                                    )}
                                </div>
                                <div className="flex w-full flex-wrap items-center justify-end gap-2 sm:w-auto">
                                    <span className="rounded-full bg-emerald-100 px-2 py-0.5 text-[10px] font-semibold text-emerald-800 dark:bg-emerald-900/50 dark:text-emerald-200">
                                        {extractionDetail.confidence} extraction confidence
                                    </span>
                                    {canReReadCachedExtraction && (
                                        <button
                                            type="button"
                                            data-smart-upload-reread-button
                                            disabled={probing || committing}
                                            onClick={() => setReReadConfirmOpen(true)}
                                            className="inline-flex cursor-pointer items-center gap-1 rounded-lg border border-teal-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-teal-800 hover:bg-teal-50 disabled:cursor-not-allowed disabled:opacity-55 dark:border-teal-800 dark:bg-slate-900 dark:text-teal-200 dark:hover:bg-teal-950/50"
                                        >
                                            <RefreshCw className={`h-3 w-3 ${reReadPending ? 'animate-spin' : ''}`} />
                                            {reReadPending ? 'Re-reading…' : 'Re-read using current AI settings'}
                                        </button>
                                    )}
                                    <button
                                        type="button"
                                        onClick={() => setManualFallback(true)}
                                        className="cursor-pointer rounded-lg border border-emerald-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-emerald-800 hover:bg-emerald-50 dark:border-emerald-800 dark:bg-slate-900 dark:text-emerald-200 dark:hover:bg-emerald-950/50"
                                    >
                                        Use manual entry instead
                                    </button>
                                </div>
                            </div>
                            <dl className="mt-2 grid grid-cols-1 gap-x-4 gap-y-2 sm:grid-cols-2 lg:grid-cols-3">
                                <div className="min-w-0">
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Account
                                    </dt>
                                    <dd className="break-words font-medium">
                                        {extractionDetail.account.financial_account_name ??
                                            extractionDetail.account.account_name ??
                                            'Not matched'}
                                    </dd>
                                </div>
                                <div className="min-w-0">
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Institution
                                    </dt>
                                    <dd className="break-words font-medium">
                                        {extractionDetail.account.institution_name ?? 'Not detected'}
                                    </dd>
                                </div>
                                <div>
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Period
                                    </dt>
                                    <dd className="font-medium whitespace-nowrap">
                                        {extractionDetail.period.start && extractionDetail.period.end
                                            ? formatCompactPeriod(
                                                  extractionDetail.period.start,
                                                  extractionDetail.period.end,
                                              )
                                            : 'Not detected'}
                                    </dd>
                                </div>
                                <div>
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Ending balance
                                    </dt>
                                    <dd className="font-mono font-medium tabular-figures">
                                        {extractionDetail.balances.closing
                                            ? formatEditableDecimal(extractionDetail.balances.closing)
                                            : 'Not detected'}
                                    </dd>
                                </div>
                                <div>
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Lines
                                    </dt>
                                    <dd className="font-medium">{extractionDetail.lines.length}</dd>
                                </div>
                                <div>
                                    <dt className="text-[10px] font-semibold uppercase tracking-wide text-emerald-800/70 dark:text-emerald-300/70">
                                        Pages read
                                    </dt>
                                    <dd className="font-medium">
                                        {extractionDetail.pages.filter((page) => page.read).length}/
                                        {extractionDetail.pages.length}
                                    </dd>
                                </div>
                            </dl>
                            <details
                                data-smart-upload-extraction-lines
                                className="mt-2 overflow-hidden rounded-lg border border-emerald-200 bg-white/55 dark:border-emerald-900/60 dark:bg-slate-950/20"
                            >
                                <summary className="cursor-pointer px-3 py-2 text-xs font-semibold text-emerald-950 marker:text-emerald-700 dark:text-emerald-100 dark:marker:text-emerald-300">
                                    Review {extractionDetail.lines.length} extracted statement{' '}
                                    {extractionDetail.lines.length === 1 ? 'line' : 'lines'}
                                    {extractionFlaggedLineCount > 0 && ` · ${extractionFlaggedLineCount} flagged`}
                                </summary>
                                <div className="border-t border-emerald-200/80 dark:border-emerald-900/60">
                                    <p className="px-3 pt-2 text-[11px] text-emerald-900/70 dark:text-emerald-200/70">
                                        These rows are imported only if you confirm the extraction below.
                                    </p>
                                    {extractionDetail.lines.length === 0 ? (
                                        <p className="px-3 pb-3 pt-1 text-[11px] font-medium text-amber-800 dark:text-amber-200">
                                            No transaction lines were extracted.
                                        </p>
                                    ) : (
                                        <div
                                            className="mt-1 max-h-72 overflow-y-auto"
                                            tabIndex={0}
                                            aria-label="Extracted statement lines"
                                        >
                                            <ul className="divide-y divide-emerald-100 dark:divide-emerald-900/40">
                                                {extractionDetail.lines.map((line, index) => (
                                                    <li
                                                        key={`${line.page}-${line.transaction_date}-${index}`}
                                                        className="px-3 py-2"
                                                    >
                                                        <div className="flex items-start justify-between gap-3">
                                                            <div className="min-w-0 flex-1">
                                                                <p className="break-words text-[11px] font-medium text-emerald-950 dark:text-emerald-50">
                                                                    {line.description}
                                                                </p>
                                                                <p className="mt-0.5 break-words text-[10px] text-emerald-900/65 dark:text-emerald-200/65">
                                                                    {line.transaction_date} · Page {line.page + 1}
                                                                    {line.reference && (
                                                                        <>
                                                                            {' '}
                                                                            · Ref{' '}
                                                                            <span className="break-all font-mono">
                                                                                {line.reference}
                                                                            </span>
                                                                        </>
                                                                    )}
                                                                </p>
                                                                {line.flags.length > 0 && (
                                                                    <div className="mt-1 flex flex-wrap gap-1">
                                                                        {line.flags.map((flag) => (
                                                                            <span
                                                                                key={flag}
                                                                                className="rounded bg-amber-100 px-1.5 py-0.5 text-[9px] font-semibold text-amber-800 dark:bg-amber-950/70 dark:text-amber-200"
                                                                            >
                                                                                {flag.replaceAll('_', ' ')}
                                                                            </span>
                                                                        ))}
                                                                    </div>
                                                                )}
                                                            </div>
                                                            <div className="max-w-[42%] shrink-0 text-right">
                                                                <p className="break-all font-mono text-[11px] font-semibold tabular-figures text-emerald-950 dark:text-emerald-50">
                                                                    {formatEditableDecimal(line.amount)}
                                                                </p>
                                                                <p className="mt-0.5 text-[10px] text-emerald-900/65 dark:text-emerald-200/65">
                                                                    {formatExtractionLineConfidence(line.confidence)}{' '}
                                                                    confidence
                                                                </p>
                                                                {line.running_balance && (
                                                                    <p className="mt-0.5 break-all font-mono text-[9px] tabular-figures text-emerald-900/55 dark:text-emerald-200/55">
                                                                        Balance{' '}
                                                                        {formatEditableDecimal(line.running_balance)}
                                                                    </p>
                                                                )}
                                                            </div>
                                                        </div>
                                                    </li>
                                                ))}
                                            </ul>
                                        </div>
                                    )}
                                </div>
                            </details>
                            {extractionDetail.checks.some((check) => !check.passed) && (
                                <div className="mt-2 rounded-lg border border-amber-200 bg-amber-50/80 px-2.5 py-1.5 text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200">
                                    <p className="font-semibold">Review these extraction warnings</p>
                                    <div
                                        className="mt-0.5 max-h-32 overflow-y-auto pr-1"
                                        tabIndex={0}
                                        role="region"
                                        aria-label="Extraction warnings"
                                    >
                                        <ul className="list-disc pl-4 text-[11px]">
                                            {extractionDetail.checks
                                                .filter((check) => !check.passed)
                                                .map((check) => (
                                                    <li key={check.name}>
                                                        {check.detail ?? check.name.replaceAll('_', ' ')}
                                                    </li>
                                                ))}
                                        </ul>
                                    </div>
                                </div>
                            )}
                            {extractionDetail.reasons.length > 0 && (
                                <div
                                    className="mt-1.5 max-h-20 overflow-y-auto pr-1 text-[11px] text-emerald-900/70 dark:text-emerald-200/70"
                                    tabIndex={0}
                                    role="region"
                                    aria-label="Extraction reasons"
                                >
                                    <ul className="list-disc space-y-0.5 pl-4">
                                        {extractionDetail.reasons.map((reason, index) => (
                                            <li key={`${reason}-${index}`}>{reason}</li>
                                        ))}
                                    </ul>
                                </div>
                            )}
                        </section>
                    )}

                    {probe && extractionStatus === 'rejected' && !manualFallback && (
                        <div
                            data-smart-upload-extraction-rejected
                            role="alert"
                            className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-2.5 text-xs text-rose-900 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-200"
                        >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                                <div className="flex min-w-0 items-start gap-2">
                                    <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-600 dark:text-rose-400" />
                                    <div className="min-w-0 space-y-1">
                                        <p className="font-semibold">Automatic extraction rejected this file</p>
                                        <p className="text-[11px] text-rose-800/80 dark:text-rose-300/80">
                                            {(extractionDetail?.reasons ?? probe.reasons).slice(0, 2).join(' ') ||
                                                'The file could not be verified as a bank statement.'}
                                        </p>
                                        <label className="inline-flex cursor-pointer items-start gap-1.5 font-medium">
                                            <input
                                                type="checkbox"
                                                checked={acknowledgeRejected}
                                                onChange={(e) => setAcknowledgeRejected(e.target.checked)}
                                                className="mt-0.5 rounded border-rose-300 text-rose-600 focus:ring-rose-500"
                                            />
                                            I understand extraction rejected this file and want to enter it manually
                                            anyway.
                                        </label>
                                    </div>
                                </div>
                                <button
                                    type="button"
                                    onClick={() => inputRef.current?.click()}
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border border-rose-300 bg-white px-3 py-1.5 text-xs font-semibold text-rose-700 hover:bg-rose-50 dark:border-rose-800 dark:bg-slate-900 dark:text-rose-200 dark:hover:bg-rose-950/60"
                                >
                                    <Upload className="h-3.5 w-3.5" />
                                    Choose another file
                                </button>
                            </div>
                        </div>
                    )}

                    {probe && extractionStatus === 'failed' && !manualFallback && (
                        <div
                            data-smart-upload-extraction-failed
                            role="alert"
                            className="flex items-start gap-2 rounded-xl border border-amber-200 bg-amber-50/80 px-3 py-2.5 text-xs text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200"
                        >
                            <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                            <div className="space-y-0.5">
                                <p className="font-semibold">Automatic statement reading failed</p>
                                <p className="text-[11px] text-amber-800/80 dark:text-amber-300/80">
                                    {(extractionDetail?.reasons ?? []).slice(0, 2).join(' ') ||
                                        'Enter the account, period, and ending balance manually below.'}
                                </p>
                            </div>
                        </div>
                    )}

                    {probe && !hasExtraction && (
                        <div
                            data-smart-upload-extraction-unavailable
                            data-smart-upload-unreadable-notice
                            role="status"
                            aria-live="polite"
                            className="flex items-start gap-2 rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-xs text-slate-700 dark:border-slate-700 dark:bg-slate-900/60 dark:text-slate-300"
                        >
                            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-slate-500 dark:text-slate-400" />
                            <div className="space-y-0.5">
                                <p className="font-medium">Automatic page extraction is unavailable for this file</p>
                                <p className="text-[11px] text-slate-500 dark:text-slate-400">
                                    {file.type === 'application/pdf'
                                        ? (pdfRuntimeManualMessage ??
                                          'Automatic PDF extraction is unavailable for this file or workspace; use the detected fields or enter them manually.')
                                        : 'Automatic extraction currently applies to readable PDF, PNG, and JPEG statements when vision extraction is configured. Enter or confirm the fields manually.'}
                                </p>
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

                    {showReviewForm && (
                        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
                            <div>
                                <label
                                    htmlFor="smart-upload-account"
                                    className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300"
                                >
                                    Account *
                                </label>
                                <select
                                    ref={accountSelectRef}
                                    id="smart-upload-account"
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
                                <label
                                    htmlFor="smart-upload-start-date"
                                    className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300"
                                >
                                    Start date *
                                </label>
                                <input
                                    id="smart-upload-start-date"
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
                                <label
                                    htmlFor="smart-upload-end-date"
                                    className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300"
                                >
                                    End date *
                                </label>
                                <input
                                    id="smart-upload-end-date"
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
                                <label
                                    htmlFor="smart-upload-ending-balance"
                                    className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300"
                                >
                                    {isAttachingExisting ? 'Ending balance (existing session)' : 'Ending balance *'}
                                </label>
                                <input
                                    id="smart-upload-ending-balance"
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

                    {showReviewForm && willReplaceExistingDocument && overlappingRecon && (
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

                    {showReviewForm && otherOpenReconForAccount && (
                        <div className="rounded-lg border border-amber-200 bg-amber-50/80 px-3 py-2 text-xs text-amber-900 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-200">
                            This account already has an in-progress reconciliation (
                            {otherOpenReconForAccount.statement_start_date} –{' '}
                            {otherOpenReconForAccount.statement_end_date}). Finalize it before starting a later month so
                            opening balances stay accurate.
                        </div>
                    )}

                    {showReviewForm && (
                        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                            <div className="flex flex-wrap items-center gap-3">
                                <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-slate-600 dark:text-slate-300">
                                    <input
                                        type="checkbox"
                                        checked={autoMatch}
                                        onChange={(e) => setAutoMatch(e.target.checked)}
                                        className="rounded border-slate-300 text-[var(--color-app-header-teal)] focus:ring-[var(--color-app-header-teal)]"
                                    />
                                    {useExtractionCommit
                                        ? 'Auto-match exact suggestions after confirming extraction'
                                        : 'Auto-match exact suggestions on upload'}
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
                                        {useExtractionCommit
                                            ? autoMatch
                                                ? 'Confirm extraction & auto-match'
                                                : 'Confirm extraction'
                                            : willReplaceExistingDocument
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

            {probeErrorKind && (
                <div
                    data-smart-upload-error-kind={probeErrorKind}
                    {...(probeErrorKind === 'not-statement'
                        ? { 'data-smart-upload-not-statement': true }
                        : { 'data-smart-upload-file-error': true })}
                    role="alert"
                    className="mt-2.5 flex flex-wrap items-center justify-between gap-2.5 rounded-lg border border-rose-200 bg-rose-50 px-3 py-2.5 text-xs text-rose-800 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-200"
                >
                    <div className="flex min-w-0 items-start gap-2">
                        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-600 dark:text-rose-400" />
                        <div className="min-w-0 space-y-0.5">
                            <p className="font-semibold text-rose-900 dark:text-rose-100">
                                {uploadErrorTitle(probeErrorKind)}
                            </p>
                            {error && <p className="text-[11px] text-rose-700/90 dark:text-rose-300/90">{error}</p>}
                        </div>
                    </div>
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                        {probeErrorKind === 'pdf-runtime' && (
                            <button
                                type="button"
                                onClick={startPdfRuntimeManualFallback}
                                className="inline-flex cursor-pointer items-center rounded-lg border border-rose-300 bg-white px-3 py-1.5 text-xs font-semibold text-rose-700 shadow-2xs hover:bg-rose-50 dark:border-rose-800 dark:bg-slate-900 dark:text-rose-200 dark:hover:bg-rose-950/60"
                            >
                                Enter manually without extraction
                            </button>
                        )}
                        <button
                            type="button"
                            onClick={() => inputRef.current?.click()}
                            className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border border-rose-300 bg-white px-3 py-1.5 text-xs font-semibold text-rose-700 shadow-2xs hover:bg-rose-50 dark:border-rose-800 dark:bg-slate-900 dark:text-rose-200 dark:hover:bg-rose-950/60"
                        >
                            <Upload className="h-3.5 w-3.5" />
                            Choose another file
                        </button>
                    </div>
                </div>
            )}

            {error && !probeErrorKind && (
                <div
                    role="alert"
                    className="mt-2.5 flex items-center gap-1.5 rounded-lg border border-rose-200 bg-rose-50 px-3 py-1.5 text-xs font-medium text-rose-700 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300"
                >
                    <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                    {error}
                </div>
            )}

            {reReadConfirmOpen && (
                <ConfirmModal
                    title="Re-read this statement?"
                    subtitle="Uses the current Vision model chain"
                    message={
                        <div className="space-y-2">
                            <p>
                                This starts a new AI extraction of the same file using the workspace's current Vision
                                model chain, which may use paid AI capacity.
                            </p>
                            <p>
                                When the new extraction starts, it replaces the saved review shown here. New extracted
                                values may overwrite the prefilled account, period, balance, and lines. Nothing is
                                imported or posted automatically.
                            </p>
                        </div>
                    }
                    confirmLabel="Re-read statement"
                    cancelLabel="Keep saved read"
                    destructive={false}
                    icon={<RefreshCw className="h-6 w-6" style={{ color: '#2a9d8f' }} />}
                    onCancel={() => setReReadConfirmOpen(false)}
                    onConfirm={confirmReRead}
                    isLoading={probing}
                />
            )}
        </div>
    );
}
