import {
    AlertCircle,
    CheckCircle2,
    ChevronDown,
    ChevronRight,
    Download,
    FileSpreadsheet,
    Loader2,
    Upload,
} from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { Modal } from '@/components/ui/Modal';
import { getJsonHeaders } from '@/lib/csrf';
import { parseCsv, triggerBlobDownload } from '@/lib/csv';
import { formatMoney } from '@/lib/money';
import { workspacePath } from '@/types/books';

interface ImportJournalEntriesModalProps {
    open: boolean;
    onClose: () => void;
    slug: string;
    currency: string;
    canPost: boolean;
    onImported: () => void;
}

type WizardStep = 'upload' | 'map' | 'preview' | 'complete';
type ReviewTab = 'all' | 'valid' | 'invalid';

interface JournalColumnMapping {
    reference_number: string;
    date: string;
    category_name: string;
    category_number: string;
    party: string;
    department: string;
    location: string;
    debit: string;
    credit: string;
    memo: string;
    description: string;
}

interface ValidatedJournalLine {
    row: number;
    account_id?: string | null;
    account_name?: string | null;
    debit: string;
    credit: string;
    description?: string | null;
}

interface ValidatedJournalGroup {
    reference_number: string;
    entry_date: string;
    valid: boolean;
    total_debit: string;
    total_credit: string;
    errors: string[];
    lines: ValidatedJournalLine[];
}

interface JournalValidateResponse {
    groups: ValidatedJournalGroup[];
    valid_count: number;
    invalid_count: number;
}

interface JournalCommitResponse {
    imported: number;
    failed: number;
    total: number;
    results: Array<{
        reference_number: string;
        success: boolean;
        entry_number?: string | null;
        error?: string | null;
    }>;
}

const DATE_FORMATS = [
    { value: 'YYYY-MM-DD', label: 'YYYY-MM-DD (2026-12-01)' },
    { value: 'MM/DD/YYYY', label: 'MM/DD/YYYY (12/01/2026)' },
    { value: 'M/D/YYYY', label: 'M/D/YYYY (12/1/2026)' },
    { value: 'DD/MM/YYYY', label: 'DD/MM/YYYY (01/12/2026)' },
    { value: 'MM/DD/YY', label: 'MM/DD/YY (12/01/26)' },
    { value: 'YYYY/MM/DD', label: 'YYYY/MM/DD (2026/12/01)' },
];

const SAMPLE_JOURNAL_CSV = [
    'Reference #,Date,Category Number,Category Name,Party,Department,Location,Debit,Credit,Memo,Description',
    'JE-IMP-001,2026-12-12,60100,Operating Expenses,Meralco & PLDT Enterprise,Operations,Makati HQ,3500.00,,December utility accrual,Office electricity accrual',
    'JE-IMP-001,2026-12-12,20100,Accounts Payable,Meralco & PLDT Enterprise,Operations,Makati HQ,,3500.00,December utility accrual,Accrued payable',
].join('\n');

function autoDetectJournalMapping(headers: string[]): JournalColumnMapping {
    const lower = headers.map((h) => h.toLowerCase().trim());
    const find = (candidates: string[]): string => {
        for (const c of candidates) {
            const exact = lower.findIndex((h) => h === c);
            if (exact !== -1) return headers[exact];
        }
        for (const c of candidates) {
            const partial = lower.findIndex((h) => h.includes(c));
            if (partial !== -1) return headers[partial];
        }
        return '';
    };
    const detected = {
        reference_number: find(['reference #', 'reference_number', 'reference', 'ref #', 'journal #', 'entry #']),
        date: find(['date', 'entry date', 'entry_date', 'posting date']),
        category_name: find(['category name', 'category_name', 'account name', 'account', 'category']),
        category_number: find(['category number', 'category_number', 'account number', 'account code', 'code']),
        party: find(['party', 'payee', 'vendor', 'customer', 'name']),
        department: find(['department', 'dept']),
        location: find(['location', 'branch']),
        debit: find(['debit', 'debit amount', 'dr']),
        credit: find(['credit', 'credit amount', 'cr']),
        memo: find(['memo', 'notes', 'header memo']),
        description: find(['description', 'line description', 'particulars']),
    };
    if (detected.category_name && detected.category_name === detected.category_number) {
        detected.category_name = '';
    }
    return detected;
}

export default function ImportJournalEntriesModal({
    open,
    onClose,
    slug,
    currency,
    canPost,
    onImported,
}: ImportJournalEntriesModalProps) {
    const fileInputRef = useRef<HTMLInputElement>(null);
    const [step, setStep] = useState<WizardStep>('upload');
    const [dateFormat, setDateFormat] = useState('YYYY-MM-DD');
    const [postImmediately, setPostImmediately] = useState(false);

    const [fileName, setFileName] = useState('');
    const [headers, setHeaders] = useState<string[]>([]);
    const [rawRows, setRawRows] = useState<Record<string, string>[]>([]);
    const [mapping, setMapping] = useState<JournalColumnMapping>({
        reference_number: '',
        date: '',
        category_name: '',
        category_number: '',
        party: '',
        department: '',
        location: '',
        debit: '',
        credit: '',
        memo: '',
        description: '',
    });

    const [groups, setGroups] = useState<ValidatedJournalGroup[]>([]);
    const [expandedRefs, setExpandedRefs] = useState<Set<string>>(() => new Set());
    const [reviewTab, setReviewTab] = useState<ReviewTab>('all');
    const [isValidating, setIsValidating] = useState(false);
    const [isCommitting, setIsCommitting] = useState(false);
    const [errorMsg, setErrorMsg] = useState<string | null>(null);
    const [commitResult, setCommitResult] = useState<JournalCommitResponse | null>(null);

    const resetWizard = useCallback(() => {
        setStep('upload');
        setFileName('');
        setHeaders([]);
        setRawRows([]);
        setGroups([]);
        setExpandedRefs(new Set());
        setReviewTab('all');
        setErrorMsg(null);
        setCommitResult(null);
    }, []);

    const handleClose = useCallback(() => {
        if (isValidating || isCommitting) return;
        const didImport = (commitResult?.imported ?? 0) > 0;
        resetWizard();
        onClose();
        if (didImport) onImported();
    }, [isValidating, isCommitting, commitResult, resetWizard, onClose, onImported]);

    const handleFileSelected = useCallback((file: File | undefined) => {
        if (!file) return;
        setErrorMsg(null);
        const reader = new FileReader();
        reader.onload = () => {
            const text = typeof reader.result === 'string' ? reader.result : '';
            const parsed = parseCsv(text);
            if (parsed.headers.length === 0 || parsed.rows.length === 0) {
                setErrorMsg('The CSV file is empty or has no data rows.');
                return;
            }
            setFileName(file.name);
            setHeaders(parsed.headers);
            setRawRows(parsed.rows);
            setMapping(autoDetectJournalMapping(parsed.headers));
        };
        reader.readAsText(file);
    }, []);

    const buildMappedRows = useCallback(() => {
        return rawRows.map((r, idx) => ({
            row: idx + 2,
            reference_number: r[mapping.reference_number] ?? '',
            date: r[mapping.date] ?? '',
            ...(mapping.category_name ? { category_name: r[mapping.category_name] ?? '' } : {}),
            ...(mapping.category_number ? { category_number: r[mapping.category_number] ?? '' } : {}),
            ...(mapping.party ? { party: r[mapping.party] ?? '' } : {}),
            ...(mapping.department ? { department: r[mapping.department] ?? '' } : {}),
            ...(mapping.location ? { location: r[mapping.location] ?? '' } : {}),
            ...(mapping.debit ? { debit: r[mapping.debit] ?? '' } : {}),
            ...(mapping.credit ? { credit: r[mapping.credit] ?? '' } : {}),
            ...(mapping.memo ? { memo: r[mapping.memo] ?? '' } : {}),
            ...(mapping.description ? { description: r[mapping.description] ?? '' } : {}),
        }));
    }, [rawRows, mapping]);

    const handleValidate = useCallback(async () => {
        if (!slug) return;
        if (!mapping.reference_number || !mapping.date || (!mapping.category_name && !mapping.category_number)) {
            setErrorMsg('Map Reference #, Date, and Category Name or Category Number before validating.');
            return;
        }
        setIsValidating(true);
        setErrorMsg(null);
        try {
            const res = await fetch(workspacePath(slug, '/transactions/import/journals/validate'), {
                method: 'POST',
                headers: getJsonHeaders(),
                body: JSON.stringify({
                    date_format: dateFormat,
                    rows: buildMappedRows(),
                }),
            });
            if (!res.ok) {
                const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                setErrorMsg(errBody?.message || errBody?.error || `Validation failed (${res.status}).`);
                return;
            }
            const data = (await res.json()) as JournalValidateResponse;
            if (!Array.isArray(data.groups)) {
                throw new Error('Unexpected validation response from the server.');
            }
            setGroups(data.groups);
            setExpandedRefs(new Set((data.groups ?? []).slice(0, 3).map((g) => g.reference_number)));
            setStep('preview');
        } catch (err) {
            setErrorMsg(err instanceof Error ? err.message : 'Validation request failed.');
        } finally {
            setIsValidating(false);
        }
    }, [slug, mapping, dateFormat, buildMappedRows]);

    const validGroupRefs = useMemo(
        () => new Set(groups.filter((g) => g.valid).map((g) => g.reference_number)),
        [groups],
    );

    const handleCommit = useCallback(async () => {
        if (!slug || validGroupRefs.size === 0 || isCommitting) return;
        setIsCommitting(true);
        setErrorMsg(null);
        try {
            const validRows = buildMappedRows().filter((r) => validGroupRefs.has(r.reference_number));
            const res = await fetch(workspacePath(slug, '/transactions/import/journals/commit'), {
                method: 'POST',
                headers: getJsonHeaders(),
                body: JSON.stringify({
                    date_format: dateFormat,
                    post: canPost && postImmediately,
                    rows: validRows,
                }),
            });
            if (!res.ok) {
                const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                setErrorMsg(errBody?.message || errBody?.error || `Import failed (${res.status}).`);
                return;
            }
            const data = (await res.json()) as JournalCommitResponse;
            if (typeof data.imported !== 'number' || !Array.isArray(data.results)) {
                throw new Error('Unexpected import response from the server.');
            }
            setCommitResult(data);
            setStep('complete');
        } catch (err) {
            setErrorMsg(err instanceof Error ? err.message : 'Import request failed.');
        } finally {
            setIsCommitting(false);
        }
    }, [slug, validGroupRefs, isCommitting, buildMappedRows, dateFormat, canPost, postImmediately]);

    const validCount = useMemo(() => groups.filter((g) => g.valid).length, [groups]);
    const invalidCount = useMemo(() => groups.filter((g) => !g.valid).length, [groups]);

    const visibleGroups = useMemo(() => {
        if (reviewTab === 'valid') return groups.filter((g) => g.valid);
        if (reviewTab === 'invalid') return groups.filter((g) => !g.valid);
        return groups;
    }, [groups, reviewTab]);

    if (!open) return null;

    const canProceedMap = Boolean(
        mapping.reference_number && mapping.date && (mapping.category_name || mapping.category_number),
    );

    return (
        <Modal
            open={open}
            onClose={handleClose}
            title="Import Journal Entries"
            description="Upload multi-line journal entries grouped by Reference #, verify debit/credit balance, and import."
            size={step === 'preview' || step === 'complete' ? 'xl' : 'lg'}
            footer={
                <div className="flex w-full flex-col-reverse gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <div className="flex flex-col-reverse gap-2 sm:flex-row">
                        {step === 'map' && (
                            <button
                                type="button"
                                onClick={() => setStep('upload')}
                                disabled={isValidating}
                                className="h-9 cursor-pointer rounded-lg border border-slate-200 px-3 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                            >
                                Back
                            </button>
                        )}
                        {step === 'preview' && (
                            <button
                                type="button"
                                onClick={() => setStep('map')}
                                disabled={isCommitting}
                                className="h-9 cursor-pointer rounded-lg border border-slate-200 px-3 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                            >
                                Back to Mapping
                            </button>
                        )}
                    </div>
                    <div className="flex flex-col-reverse gap-2 sm:flex-row sm:items-center">
                        {step !== 'complete' && (
                            <button
                                type="button"
                                onClick={handleClose}
                                disabled={isValidating || isCommitting}
                                className="h-9 cursor-pointer rounded-lg bg-slate-100 px-4 text-xs font-medium text-slate-700 hover:bg-slate-200 disabled:opacity-50 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
                            >
                                Cancel
                            </button>
                        )}
                        {step === 'upload' && (
                            <button
                                type="button"
                                disabled={rawRows.length === 0}
                                onClick={() => setStep('map')}
                                data-testid="journal-import-next-map"
                                className="h-9 cursor-pointer rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                            >
                                Map Columns ({rawRows.length} lines)
                            </button>
                        )}
                        {step === 'map' && (
                            <button
                                type="button"
                                disabled={!canProceedMap || isValidating}
                                onClick={() => void handleValidate()}
                                data-testid="journal-import-validate-btn"
                                className="flex h-9 cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                            >
                                {isValidating && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                                {isValidating ? 'Validating…' : 'Validate Journals'}
                            </button>
                        )}
                        {step === 'preview' && (
                            <button
                                type="button"
                                disabled={validCount === 0 || isCommitting}
                                onClick={() => void handleCommit()}
                                data-testid="journal-import-commit-btn"
                                className="flex h-9 cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                            >
                                {isCommitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                                {isCommitting
                                    ? 'Importing…'
                                    : `Import ${validCount} Valid Journal${validCount !== 1 ? 's' : ''}`}
                            </button>
                        )}
                        {step === 'complete' && (
                            <button
                                type="button"
                                onClick={handleClose}
                                data-testid="journal-import-done-btn"
                                className="h-9 cursor-pointer rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90"
                            >
                                Done
                            </button>
                        )}
                    </div>
                </div>
            }
        >
            <div data-testid="import-journals-modal" className="space-y-4">
                <div className="flex items-center gap-2 text-xs">
                    {(['upload', 'map', 'preview', 'complete'] as const).map((s, idx) => {
                        const labels = ['1. Upload CSV', '2. Map Columns', '3. Preview Groups', '4. Complete'];
                        const active = step === s;
                        return (
                            <span
                                key={s}
                                className={`rounded-full px-2.5 py-0.5 font-medium ${
                                    active
                                        ? 'bg-emerald-100 text-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300'
                                        : 'bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400'
                                }`}
                            >
                                {labels[idx]}
                            </span>
                        );
                    })}
                </div>

                {errorMsg && (
                    <div className="flex items-start gap-2 rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-900 dark:bg-rose-950/40 dark:text-rose-300">
                        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                        <span>{errorMsg}</span>
                    </div>
                )}

                {step === 'upload' && (
                    <div className="space-y-4">
                        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                            <div>
                                <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                                    CSV Date Format
                                </label>
                                <select
                                    value={dateFormat}
                                    onChange={(e) => setDateFormat(e.target.value)}
                                    className="h-9 w-full rounded-lg border border-slate-200 bg-white px-2.5 text-xs text-slate-800 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                                >
                                    {DATE_FORMATS.map((f) => (
                                        <option key={f.value} value={f.value}>
                                            {f.label}
                                        </option>
                                    ))}
                                </select>
                            </div>
                            {canPost && (
                                <div className="flex items-end pb-1.5">
                                    <label className="flex cursor-pointer items-center gap-2 text-xs text-slate-700 dark:text-slate-300">
                                        <input
                                            type="checkbox"
                                            checked={postImmediately}
                                            onChange={(e) => setPostImmediately(e.target.checked)}
                                            className="h-4 w-4 rounded border-slate-300 accent-[var(--color-app-header-teal,#1a6b3c)]"
                                        />
                                        Post imported journals immediately
                                    </label>
                                </div>
                            )}
                        </div>

                        <div
                            onDragOver={(e) => e.preventDefault()}
                            onDrop={(e) => {
                                e.preventDefault();
                                handleFileSelected(e.dataTransfer.files?.[0]);
                            }}
                            className="flex flex-col items-center justify-center rounded-xl border-2 border-dashed border-slate-300 bg-slate-50/70 px-6 py-8 text-center dark:border-slate-700 dark:bg-slate-800/40"
                        >
                            <input
                                ref={fileInputRef}
                                type="file"
                                accept=".csv,text/csv"
                                className="hidden"
                                onChange={(e) => handleFileSelected(e.target.files?.[0])}
                            />
                            <Upload className="mb-2 h-7 w-7 text-slate-400" />
                            {fileName ? (
                                <div className="space-y-1">
                                    <p className="text-sm font-medium text-emerald-700 dark:text-emerald-400">
                                        {fileName}
                                    </p>
                                    <p className="text-xs text-slate-500">
                                        {rawRows.length} journal line{rawRows.length !== 1 ? 's' : ''} detected across{' '}
                                        {headers.length} columns
                                    </p>
                                </div>
                            ) : (
                                <p className="text-xs text-slate-600 dark:text-slate-300">
                                    Drag and drop a journal entries CSV here, or choose a file below.
                                </p>
                            )}
                            <div className="mt-3 flex items-center gap-2">
                                <button
                                    type="button"
                                    onClick={() => fileInputRef.current?.click()}
                                    className="cursor-pointer rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                                >
                                    Choose CSV File
                                </button>
                                <button
                                    type="button"
                                    onClick={() =>
                                        triggerBlobDownload(
                                            new Blob([SAMPLE_JOURNAL_CSV], { type: 'text/csv;charset=utf-8' }),
                                            'journal-entries-template.csv',
                                        )
                                    }
                                    className="flex cursor-pointer items-center gap-1 rounded-lg px-3 py-1.5 text-xs font-medium text-[var(--color-app-header-teal,#1a6b3c)] hover:underline"
                                >
                                    <Download className="h-3.5 w-3.5" />
                                    Sample CSV
                                </button>
                            </div>
                        </div>
                    </div>
                )}

                {step === 'map' && (
                    <div className="space-y-3">
                        <p className="text-xs text-slate-500 dark:text-slate-400">
                            Rows sharing the same Reference # are grouped into one balanced journal entry. Map either
                            Category Name or Category Number.
                        </p>
                        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
                            {(
                                [
                                    ['reference_number', 'Reference # *'],
                                    ['date', 'Date *'],
                                    ['category_name', 'Category Name'],
                                    ['category_number', 'Category Number'],
                                    ['debit', 'Debit Amount'],
                                    ['credit', 'Credit Amount'],
                                    ['party', 'Party'],
                                    ['department', 'Department'],
                                    ['location', 'Location'],
                                    ['memo', 'Memo'],
                                    ['description', 'Line Description'],
                                ] as const
                            ).map(([field, label]) => (
                                <div key={field}>
                                    <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                                        {label}
                                    </label>
                                    <select
                                        value={mapping[field]}
                                        onChange={(e) => setMapping((prev) => ({ ...prev, [field]: e.target.value }))}
                                        className="h-9 w-full rounded-lg border border-slate-200 bg-white px-2.5 text-xs text-slate-800 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                                    >
                                        <option value="">— Not mapped —</option>
                                        {headers.map((h) => (
                                            <option key={h} value={h}>
                                                {h}
                                            </option>
                                        ))}
                                    </select>
                                </div>
                            ))}
                        </div>
                    </div>
                )}

                {step === 'preview' && (
                    <div className="space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex items-center gap-1.5 text-xs">
                                {(
                                    [
                                        ['all', `All (${groups.length})`],
                                        ['valid', `Balanced & Valid (${validCount})`],
                                        ['invalid', `Invalid (${invalidCount})`],
                                    ] as const
                                ).map(([tab, label]) => (
                                    <button
                                        key={tab}
                                        type="button"
                                        onClick={() => setReviewTab(tab)}
                                        className={`cursor-pointer rounded-md px-2.5 py-1 font-medium ${
                                            reviewTab === tab
                                                ? 'bg-slate-900 text-white dark:bg-slate-100 dark:text-slate-900'
                                                : 'bg-slate-100 text-slate-600 hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-300'
                                        }`}
                                    >
                                        {label}
                                    </button>
                                ))}
                            </div>
                        </div>

                        <div className="max-h-80 space-y-2 overflow-auto">
                            {visibleGroups.length === 0 && (
                                <div className="flex flex-col items-center justify-center rounded-lg border border-slate-200 px-4 py-10 text-center dark:border-slate-700">
                                    <p className="text-xs font-semibold text-slate-700 dark:text-slate-200">
                                        {reviewTab === 'invalid'
                                            ? 'No invalid journals'
                                            : reviewTab === 'valid'
                                              ? 'No valid journals yet'
                                              : 'No journals to review'}
                                    </p>
                                    <p className="mt-1 max-w-xs text-[11px] text-slate-500 dark:text-slate-400">
                                        {reviewTab === 'invalid'
                                            ? 'Every grouped journal passed validation.'
                                            : reviewTab === 'valid'
                                              ? 'Fix the CSV or mapping, then validate again.'
                                              : 'Validate the CSV to review its journals.'}
                                    </p>
                                </div>
                            )}
                            {visibleGroups.map((g) => {
                                const expanded = expandedRefs.has(g.reference_number);
                                return (
                                    <div
                                        key={g.reference_number}
                                        className={`rounded-lg border ${
                                            g.valid
                                                ? 'border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-900'
                                                : 'border-rose-200 bg-rose-50/40 dark:border-rose-900 dark:bg-rose-950/20'
                                        }`}
                                    >
                                        <button
                                            type="button"
                                            onClick={() =>
                                                setExpandedRefs((prev) => {
                                                    const next = new Set(prev);
                                                    if (next.has(g.reference_number)) next.delete(g.reference_number);
                                                    else next.add(g.reference_number);
                                                    return next;
                                                })
                                            }
                                            className="flex w-full cursor-pointer items-center justify-between gap-2 px-3 py-2 text-left text-xs"
                                        >
                                            <div className="flex min-w-0 items-center gap-2">
                                                {expanded ? (
                                                    <ChevronDown className="h-3.5 w-3.5 text-slate-400" />
                                                ) : (
                                                    <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
                                                )}
                                                <span className="font-mono font-semibold text-slate-800 dark:text-slate-100">
                                                    {g.reference_number}
                                                </span>
                                                <span className="text-slate-500">{g.entry_date}</span>
                                                <span className="text-slate-400">
                                                    ({g.lines.length} line{g.lines.length !== 1 ? 's' : ''})
                                                </span>
                                            </div>
                                            <div className="flex items-center gap-3">
                                                <span className="font-mono text-slate-600 dark:text-slate-300">
                                                    Dr {formatMoney(g.total_debit, currency)} / Cr{' '}
                                                    {formatMoney(g.total_credit, currency)}
                                                </span>
                                                {g.valid ? (
                                                    <span className="inline-flex items-center gap-1 text-emerald-600">
                                                        <CheckCircle2 className="h-3.5 w-3.5" />
                                                        Valid
                                                    </span>
                                                ) : (
                                                    <span className="font-medium text-rose-600">Invalid</span>
                                                )}
                                            </div>
                                        </button>
                                        {g.errors.length > 0 && (
                                            <div className="border-t border-rose-200/70 px-3 py-1.5 text-[11px] text-rose-700 dark:border-rose-900 dark:text-rose-300">
                                                {g.errors.join(' · ')}
                                            </div>
                                        )}
                                        {expanded && (
                                            <div className="border-t border-slate-100 dark:border-slate-800">
                                                <table className="w-full text-left text-[11px]">
                                                    <thead className="bg-slate-50 text-slate-500 dark:bg-slate-800/70 dark:text-slate-400">
                                                        <tr>
                                                            <th className="px-3 py-1.5">Row</th>
                                                            <th className="px-3 py-1.5">Account</th>
                                                            <th className="px-3 py-1.5">Description</th>
                                                            <th className="px-3 py-1.5 text-right">Debit</th>
                                                            <th className="px-3 py-1.5 text-right">Credit</th>
                                                        </tr>
                                                    </thead>
                                                    <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                                        {g.lines.map((line) => (
                                                            <tr key={`${g.reference_number}-${line.row}`}>
                                                                <td className="px-3 py-1 font-mono text-slate-400">
                                                                    {line.row}
                                                                </td>
                                                                <td className="px-3 py-1 font-medium text-slate-700 dark:text-slate-200">
                                                                    {line.account_name || 'Unresolved account'}
                                                                </td>
                                                                <td className="px-3 py-1 text-slate-500">
                                                                    {line.description || '—'}
                                                                </td>
                                                                <td className="px-3 py-1 text-right font-mono">
                                                                    {line.debit && line.debit !== '0.00'
                                                                        ? formatMoney(line.debit, currency)
                                                                        : ''}
                                                                </td>
                                                                <td className="px-3 py-1 text-right font-mono">
                                                                    {line.credit && line.credit !== '0.00'
                                                                        ? formatMoney(line.credit, currency)
                                                                        : ''}
                                                                </td>
                                                            </tr>
                                                        ))}
                                                    </tbody>
                                                </table>
                                            </div>
                                        )}
                                    </div>
                                );
                            })}
                        </div>
                    </div>
                )}

                {step === 'complete' && commitResult && (
                    <div className="space-y-3">
                        <div className="flex items-center gap-2 rounded-lg border border-emerald-200 bg-emerald-50 px-3 py-2.5 text-xs text-emerald-800 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-300">
                            <FileSpreadsheet className="h-4 w-4 shrink-0" />
                            <span>
                                Imported <strong>{commitResult.imported}</strong> of {commitResult.total} journal
                                {commitResult.total !== 1 ? 's' : ''}
                                {commitResult.failed > 0 ? ` (${commitResult.failed} failed)` : ''}.
                            </span>
                        </div>
                        <div className="max-h-72 overflow-auto rounded-lg border border-slate-200 dark:border-slate-700">
                            <table className="w-full text-left text-xs">
                                <thead className="sticky top-0 bg-slate-50 text-[11px] font-semibold text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                    <tr>
                                        <th className="px-3 py-2">Reference #</th>
                                        <th className="px-3 py-2">Result</th>
                                        <th className="px-3 py-2">Entry # / Error</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {commitResult.results.map((res) => (
                                        <tr key={res.reference_number}>
                                            <td className="px-3 py-1.5 font-mono text-slate-600 dark:text-slate-300">
                                                {res.reference_number}
                                            </td>
                                            <td className="px-3 py-1.5">
                                                {res.success ? (
                                                    <span className="font-medium text-emerald-600">Imported</span>
                                                ) : (
                                                    <span className="font-medium text-rose-600">Failed</span>
                                                )}
                                            </td>
                                            <td className="px-3 py-1.5 text-slate-700 dark:text-slate-300">
                                                {res.success ? res.entry_number || 'Created' : res.error || 'Failed'}
                                            </td>
                                        </tr>
                                    ))}
                                </tbody>
                            </table>
                        </div>
                    </div>
                )}
            </div>
        </Modal>
    );
}
