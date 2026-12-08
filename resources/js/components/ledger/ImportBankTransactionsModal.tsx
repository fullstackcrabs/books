import { AlertCircle, CheckCircle2, Download, FileSpreadsheet, Loader2, RefreshCw, Upload } from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { Combobox } from '@/components/ui/Combobox';
import { Modal } from '@/components/ui/Modal';
import { getJsonHeaders } from '@/lib/csrf';
import { parseCsv, triggerBlobDownload } from '@/lib/csv';
import type { AccountItem } from '@/types/books';
import { workspacePath } from '@/types/books';

interface ImportBankTransactionsModalProps {
    open: boolean;
    onClose: () => void;
    slug: string;
    accounts: AccountItem[];
    canPost: boolean;
    onImported: () => void;
}

type WizardStep = 'upload' | 'map' | 'review' | 'complete';
type ReviewTab = 'all' | 'valid' | 'invalid';

interface ColumnMapping {
    date: string;
    amount: string;
    description: string;
    party: string;
    department: string;
    location: string;
    reference: string;
}

interface EditableBankRow {
    row: number;
    date: string;
    amount: string;
    description: string;
    party: string;
    department: string;
    location: string;
    reference: string;
    valid: boolean;
    normalized_date?: string | null;
    normalized_amount?: string | null;
    errors: string[];
    selected: boolean;
    dirty?: boolean;
}

interface BankValidateResponse {
    rows: Array<{
        row: number;
        valid: boolean;
        normalized_date?: string | null;
        normalized_amount?: string | null;
        errors?: string[];
    }>;
    valid_count: number;
    invalid_count: number;
}

interface BankCommitResponse {
    imported: number;
    failed: number;
    total: number;
    results: Array<{
        row: number;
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

const SAMPLE_BANK_CSV = [
    'Date,Amount,Description,Party,Department,Location,Reference',
    '2026-12-10,25000.00,Client retainer deposit,Ayala Retail Group Inc.,Commercial,Makati HQ,DEP-1001',
    '2026-12-11,-4850.00,Internet & cloud subscription,Meralco & PLDT Enterprise,Operations,Makati HQ,CHK-2041',
].join('\n');

function autoDetectMapping(headers: string[]): ColumnMapping {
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
    return {
        date: find(['date', 'posting date', 'trans date', 'transaction date']),
        amount: find(['amount', 'net amount', 'value', 'total']),
        description: find(['description', 'memo', 'narrative', 'details', 'particulars']),
        party: find(['party', 'payee', 'vendor', 'customer', 'counterparty', 'name']),
        department: find(['department', 'dept']),
        location: find(['location', 'branch', 'site']),
        reference: find(['reference', 'ref', 'check', 'ref #', 'reference number']),
    };
}

export default function ImportBankTransactionsModal({
    open,
    onClose,
    slug,
    accounts,
    canPost,
    onImported,
}: ImportBankTransactionsModalProps) {
    const fileInputRef = useRef<HTMLInputElement>(null);
    const [step, setStep] = useState<WizardStep>('upload');
    const [bankAccountId, setBankAccountId] = useState('');
    const [defaultCategoryId, setDefaultCategoryId] = useState('');
    const [dateFormat, setDateFormat] = useState('YYYY-MM-DD');
    const [positiveIsInflow, setPositiveIsInflow] = useState(true);
    const [postImmediately, setPostImmediately] = useState(false);

    const [fileName, setFileName] = useState('');
    const [headers, setHeaders] = useState<string[]>([]);
    const [rawRows, setRawRows] = useState<Record<string, string>[]>([]);
    const [mapping, setMapping] = useState<ColumnMapping>({
        date: '',
        amount: '',
        description: '',
        party: '',
        department: '',
        location: '',
        reference: '',
    });

    const [editableRows, setEditableRows] = useState<EditableBankRow[]>([]);
    const [reviewTab, setReviewTab] = useState<ReviewTab>('all');
    const [isValidating, setIsValidating] = useState(false);
    const [isCommitting, setIsCommitting] = useState(false);
    const [errorMsg, setErrorMsg] = useState<string | null>(null);
    const [commitResult, setCommitResult] = useState<BankCommitResponse | null>(null);

    const activeAccounts = useMemo(() => accounts.filter((a) => a.is_active), [accounts]);

    const bankAccountOptions = useMemo(
        () =>
            activeAccounts
                .filter((a) => a.account_type === 'asset' || a.account_type === 'liability')
                .map((a) => ({
                    value: a.id,
                    label: a.account_number ? `${a.account_number} · ${a.name}` : a.name,
                    group: a.account_type,
                })),
        [activeAccounts],
    );

    const categoryOptions = useMemo(
        () =>
            activeAccounts
                .filter((a) => a.id !== bankAccountId)
                .map((a) => ({
                    value: a.id,
                    label: a.account_number ? `${a.account_number} · ${a.name}` : a.name,
                    group: a.account_type,
                })),
        [activeAccounts, bankAccountId],
    );

    const resetWizard = useCallback(() => {
        setStep('upload');
        setFileName('');
        setHeaders([]);
        setRawRows([]);
        setEditableRows([]);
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
            setMapping(autoDetectMapping(parsed.headers));
        };
        reader.readAsText(file);
    }, []);

    const runValidate = useCallback(
        async (rowsToValidate: EditableBankRow[]) => {
            if (!slug || !bankAccountId || !defaultCategoryId) return;
            setIsValidating(true);
            setErrorMsg(null);
            try {
                const payload = {
                    bank_account_id: bankAccountId,
                    default_category_id: defaultCategoryId,
                    date_format: dateFormat,
                    positive_is_inflow: positiveIsInflow,
                    rows: rowsToValidate.map((r) => ({
                        row: r.row,
                        date: r.date,
                        amount: r.amount,
                        description: r.description,
                        ...(r.party ? { party: r.party } : {}),
                        ...(r.department ? { department: r.department } : {}),
                        ...(r.location ? { location: r.location } : {}),
                        ...(r.reference ? { reference: r.reference } : {}),
                    })),
                };
                const res = await fetch(workspacePath(slug, '/transactions/import/bank/validate'), {
                    method: 'POST',
                    headers: getJsonHeaders(),
                    body: JSON.stringify(payload),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    setErrorMsg(errBody?.message || errBody?.error || `Validation failed (${res.status}).`);
                    return;
                }
                const data = (await res.json()) as BankValidateResponse;
                if (!Array.isArray(data.rows)) {
                    throw new Error('Unexpected validation response from the server.');
                }
                const byRow = new Map(data.rows.map((r) => [r.row, r]));
                const merged = rowsToValidate.map((r) => {
                    const v = byRow.get(r.row);
                    const valid = v?.valid ?? false;
                    return {
                        ...r,
                        valid,
                        normalized_date: v?.normalized_date ?? null,
                        normalized_amount: v?.normalized_amount ?? null,
                        errors: v?.errors ?? [],
                        selected: valid,
                        dirty: false,
                    };
                });
                setEditableRows(merged);
                setStep('review');
            } catch (err) {
                setErrorMsg(err instanceof Error ? err.message : 'Validation request failed.');
            } finally {
                setIsValidating(false);
            }
        },
        [slug, bankAccountId, defaultCategoryId, dateFormat, positiveIsInflow],
    );

    const handleMapNext = useCallback(() => {
        if (!mapping.date || !mapping.amount || !mapping.description) {
            setErrorMsg('Map Date, Amount, and Description columns before validating.');
            return;
        }
        const initial: EditableBankRow[] = rawRows.map((r, idx) => ({
            row: idx + 2,
            date: r[mapping.date] ?? '',
            amount: r[mapping.amount] ?? '',
            description: r[mapping.description] ?? '',
            party: mapping.party ? (r[mapping.party] ?? '') : '',
            department: mapping.department ? (r[mapping.department] ?? '') : '',
            location: mapping.location ? (r[mapping.location] ?? '') : '',
            reference: mapping.reference ? (r[mapping.reference] ?? '') : '',
            valid: false,
            errors: [],
            selected: false,
        }));
        void runValidate(initial);
    }, [mapping, rawRows, runValidate]);

    const handleCommit = useCallback(async () => {
        const selectedRows = editableRows.filter((r) => r.valid && !r.dirty && r.selected);
        if (!slug || selectedRows.length === 0 || isCommitting) return;
        setIsCommitting(true);
        setErrorMsg(null);
        try {
            const payload = {
                bank_account_id: bankAccountId,
                default_category_id: defaultCategoryId,
                date_format: dateFormat,
                positive_is_inflow: positiveIsInflow,
                post: canPost && postImmediately,
                rows: selectedRows.map((r) => ({
                    row: r.row,
                    date: r.date,
                    amount: r.amount,
                    description: r.description,
                    ...(r.party ? { party: r.party } : {}),
                    ...(r.department ? { department: r.department } : {}),
                    ...(r.location ? { location: r.location } : {}),
                    ...(r.reference ? { reference: r.reference } : {}),
                })),
            };
            const res = await fetch(workspacePath(slug, '/transactions/import/bank/commit'), {
                method: 'POST',
                headers: getJsonHeaders(),
                body: JSON.stringify(payload),
            });
            if (!res.ok) {
                const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                setErrorMsg(errBody?.message || errBody?.error || `Import failed (${res.status}).`);
                return;
            }
            const data = (await res.json()) as BankCommitResponse;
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
    }, [
        editableRows,
        slug,
        isCommitting,
        bankAccountId,
        defaultCategoryId,
        dateFormat,
        positiveIsInflow,
        canPost,
        postImmediately,
    ]);

    const validCount = useMemo(() => editableRows.filter((r) => r.valid && !r.dirty).length, [editableRows]);
    const invalidCount = useMemo(() => editableRows.filter((r) => !r.valid || r.dirty).length, [editableRows]);
    const selectedValidCount = useMemo(
        () => editableRows.filter((r) => r.valid && !r.dirty && r.selected).length,
        [editableRows],
    );

    const visibleReviewRows = useMemo(() => {
        if (reviewTab === 'valid') return editableRows.filter((r) => r.valid);
        if (reviewTab === 'invalid') return editableRows.filter((r) => !r.valid || r.dirty);
        return editableRows;
    }, [editableRows, reviewTab]);

    if (!open) return null;

    const canProceedUpload = Boolean(bankAccountId && defaultCategoryId && rawRows.length > 0);
    const canProceedMap = Boolean(mapping.date && mapping.amount && mapping.description);

    return (
        <Modal
            open={open}
            onClose={handleClose}
            title="Import Bank Transactions"
            description="Upload a bank statement CSV, map columns, validate rows, and import into the Ledger."
            size={step === 'review' || step === 'complete' ? 'xl' : 'lg'}
            footer={
                <div className="flex w-full flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <div className="flex flex-col gap-2 sm:flex-row">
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
                        {step === 'review' && (
                            <button
                                type="button"
                                onClick={() => setStep('map')}
                                disabled={isValidating || isCommitting}
                                className="h-9 cursor-pointer rounded-lg border border-slate-200 px-3 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                            >
                                Back to Mapping
                            </button>
                        )}
                    </div>
                    <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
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
                                disabled={!canProceedUpload}
                                onClick={() => setStep('map')}
                                data-testid="bank-import-next-map"
                                className="h-9 cursor-pointer rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                            >
                                Map Columns ({rawRows.length} rows)
                            </button>
                        )}
                        {step === 'map' && (
                            <button
                                type="button"
                                disabled={!canProceedMap || isValidating}
                                onClick={handleMapNext}
                                data-testid="bank-import-validate-btn"
                                className="flex h-9 cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                            >
                                {isValidating && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                                {isValidating ? 'Validating…' : 'Validate Rows'}
                            </button>
                        )}
                        {step === 'review' && (
                            <>
                                <button
                                    type="button"
                                    disabled={isValidating || isCommitting}
                                    onClick={() => void runValidate(editableRows)}
                                    className="flex h-9 cursor-pointer items-center gap-1.5 rounded-lg border border-slate-200 px-3 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                                >
                                    <RefreshCw className={`h-3.5 w-3.5 ${isValidating ? 'animate-spin' : ''}`} />
                                    Re-validate
                                </button>
                                <button
                                    type="button"
                                    disabled={selectedValidCount === 0 || isCommitting || isValidating}
                                    onClick={() => void handleCommit()}
                                    data-testid="bank-import-commit-btn"
                                    className="flex h-9 cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                                >
                                    {isCommitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                                    {isCommitting
                                        ? 'Importing…'
                                        : `Import ${selectedValidCount} Valid Row${selectedValidCount !== 1 ? 's' : ''}`}
                                </button>
                            </>
                        )}
                        {step === 'complete' && (
                            <button
                                type="button"
                                onClick={handleClose}
                                data-testid="bank-import-done-btn"
                                className="h-9 cursor-pointer rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-xs font-medium text-white hover:opacity-90"
                            >
                                Done
                            </button>
                        )}
                    </div>
                </div>
            }
        >
            <div data-testid="import-bank-modal" className="space-y-4">
                {/* Step indicators */}
                <div className="flex items-center gap-2 text-xs">
                    {(['upload', 'map', 'review', 'complete'] as const).map((s, idx) => {
                        const labels = ['1. Setup & CSV', '2. Map Columns', '3. Review & Fix', '4. Complete'];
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
                                    Bank / Cash Account *
                                </label>
                                <Combobox
                                    options={bankAccountOptions}
                                    value={bankAccountId}
                                    onChange={setBankAccountId}
                                    placeholder="Select bank or cash account…"
                                    searchPlaceholder="Search accounts…"
                                    ariaLabel="Bank or cash account"
                                    triggerClassName="h-9 text-xs"
                                />
                            </div>
                            <div>
                                <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                                    Default Offset Category *
                                </label>
                                <Combobox
                                    options={categoryOptions}
                                    value={defaultCategoryId}
                                    onChange={setDefaultCategoryId}
                                    placeholder="Select default category…"
                                    searchPlaceholder="Search categories…"
                                    ariaLabel="Default offset category"
                                    triggerClassName="h-9 text-xs"
                                />
                            </div>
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
                            <div>
                                <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                                    Inflow Signage
                                </label>
                                <select
                                    value={positiveIsInflow ? 'positive' : 'negative'}
                                    onChange={(e) => setPositiveIsInflow(e.target.value === 'positive')}
                                    className="h-9 w-full rounded-lg border border-slate-200 bg-white px-2.5 text-xs text-slate-800 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                                >
                                    <option value="positive">Positive amounts are inflows (deposits)</option>
                                    <option value="negative">Negative amounts are inflows (deposits)</option>
                                </select>
                            </div>
                        </div>

                        {canPost && (
                            <label className="flex cursor-pointer items-center gap-2 text-xs text-slate-700 dark:text-slate-300">
                                <input
                                    type="checkbox"
                                    checked={postImmediately}
                                    onChange={(e) => setPostImmediately(e.target.checked)}
                                    className="h-4 w-4 rounded border-slate-300 accent-[var(--color-app-header-teal,#1a6b3c)]"
                                />
                                Post imported journals immediately (otherwise saved as drafts)
                            </label>
                        )}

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
                                        {rawRows.length} row{rawRows.length !== 1 ? 's' : ''} detected across{' '}
                                        {headers.length} columns
                                    </p>
                                </div>
                            ) : (
                                <p className="text-xs text-slate-600 dark:text-slate-300">
                                    Drag and drop a bank CSV file here, or choose a file below.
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
                                            new Blob([SAMPLE_BANK_CSV], { type: 'text/csv;charset=utf-8' }),
                                            'bank-import-template.csv',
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
                            Match your CSV columns to Ledger fields. Required fields are marked with *.
                        </p>
                        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                            {(
                                [
                                    ['date', 'Date *'],
                                    ['amount', 'Amount *'],
                                    ['description', 'Description *'],
                                    ['party', 'Party (optional)'],
                                    ['department', 'Department (optional)'],
                                    ['location', 'Location (optional)'],
                                    ['reference', 'Reference (optional)'],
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

                {step === 'review' && (
                    <div className="space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex items-center gap-1.5 text-xs">
                                {(
                                    [
                                        ['all', `All (${editableRows.length})`],
                                        ['valid', `Valid (${validCount})`],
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
                            <span className="text-xs text-slate-500">{selectedValidCount} selected to import</span>
                        </div>

                        <div className="max-h-80 overflow-auto rounded-lg border border-slate-200 dark:border-slate-700">
                            <table className="w-full text-left text-xs">
                                <thead className="sticky top-0 bg-slate-50 text-[11px] font-semibold text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                    <tr>
                                        <th className="w-8 px-2 py-2" />
                                        <th className="px-2 py-2">Row</th>
                                        <th className="px-2 py-2">Date</th>
                                        <th className="px-2 py-2">Amount</th>
                                        <th className="px-2 py-2">Description</th>
                                        <th className="px-2 py-2">Status</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {visibleReviewRows.length === 0 && (
                                        <tr>
                                            <td colSpan={6} className="px-4 py-10 text-center">
                                                <p className="text-xs font-semibold text-slate-700 dark:text-slate-200">
                                                    {reviewTab === 'invalid'
                                                        ? 'No invalid rows'
                                                        : reviewTab === 'valid'
                                                          ? 'No valid rows yet'
                                                          : 'No rows to review'}
                                                </p>
                                                <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                                                    {reviewTab === 'invalid'
                                                        ? 'Every validated row is ready to import.'
                                                        : reviewTab === 'valid'
                                                          ? 'Fix or re-check invalid rows before importing.'
                                                          : 'Validate the CSV to review its rows.'}
                                                </p>
                                            </td>
                                        </tr>
                                    )}
                                    {visibleReviewRows.map((r) => (
                                        <tr
                                            key={r.row}
                                            className={
                                                r.valid
                                                    ? 'bg-white dark:bg-slate-900'
                                                    : 'bg-rose-50/50 dark:bg-rose-950/20'
                                            }
                                        >
                                            <td className="px-2 py-1.5">
                                                <input
                                                    type="checkbox"
                                                    disabled={!r.valid || Boolean(r.dirty)}
                                                    checked={r.selected}
                                                    onChange={(e) =>
                                                        setEditableRows((prev) =>
                                                            prev.map((item) =>
                                                                item.row === r.row
                                                                    ? { ...item, selected: e.target.checked }
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    className="h-3.5 w-3.5 accent-[var(--color-app-header-teal,#1a6b3c)]"
                                                />
                                            </td>
                                            <td className="px-2 py-1.5 font-mono text-slate-400">{r.row}</td>
                                            <td className="px-2 py-1.5">
                                                <input
                                                    type="text"
                                                    value={r.date}
                                                    onChange={(e) =>
                                                        setEditableRows((prev) =>
                                                            prev.map((item) =>
                                                                item.row === r.row
                                                                    ? {
                                                                          ...item,
                                                                          date: e.target.value,
                                                                          dirty: true,
                                                                          selected: false,
                                                                      }
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    className="h-7 w-28 rounded border border-slate-200 bg-white px-1.5 text-xs dark:border-slate-700 dark:bg-slate-900"
                                                />
                                            </td>
                                            <td className="px-2 py-1.5">
                                                <input
                                                    type="text"
                                                    value={r.amount}
                                                    onChange={(e) =>
                                                        setEditableRows((prev) =>
                                                            prev.map((item) =>
                                                                item.row === r.row
                                                                    ? {
                                                                          ...item,
                                                                          amount: e.target.value,
                                                                          dirty: true,
                                                                          selected: false,
                                                                      }
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    className="h-7 w-24 rounded border border-slate-200 bg-white px-1.5 font-mono text-xs dark:border-slate-700 dark:bg-slate-900"
                                                />
                                            </td>
                                            <td className="px-2 py-1.5">
                                                <input
                                                    type="text"
                                                    value={r.description}
                                                    onChange={(e) =>
                                                        setEditableRows((prev) =>
                                                            prev.map((item) =>
                                                                item.row === r.row
                                                                    ? {
                                                                          ...item,
                                                                          description: e.target.value,
                                                                          dirty: true,
                                                                          selected: false,
                                                                      }
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    className="h-7 w-full min-w-[160px] rounded border border-slate-200 bg-white px-1.5 text-xs dark:border-slate-700 dark:bg-slate-900"
                                                />
                                            </td>
                                            <td className="px-2 py-1.5">
                                                {r.dirty ? (
                                                    <span className="text-amber-600 dark:text-amber-400">
                                                        Modified — click Re-validate
                                                    </span>
                                                ) : r.valid ? (
                                                    <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                                                        <CheckCircle2 className="h-3.5 w-3.5" />
                                                        Valid
                                                    </span>
                                                ) : (
                                                    <span className="text-rose-600 dark:text-rose-400">
                                                        {r.errors.join('; ') || 'Invalid'}
                                                    </span>
                                                )}
                                            </td>
                                        </tr>
                                    ))}
                                </tbody>
                            </table>
                        </div>
                    </div>
                )}

                {step === 'complete' && commitResult && (
                    <div className="space-y-3">
                        <div className="flex items-center gap-2 rounded-lg border border-emerald-200 bg-emerald-50 px-3 py-2.5 text-xs text-emerald-800 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-300">
                            <FileSpreadsheet className="h-4 w-4 shrink-0" />
                            <span>
                                Imported <strong>{commitResult.imported}</strong> of {commitResult.total} bank
                                transaction{commitResult.total !== 1 ? 's' : ''}
                                {commitResult.failed > 0 ? ` (${commitResult.failed} failed)` : ''}.
                            </span>
                        </div>
                        <div className="max-h-72 overflow-auto rounded-lg border border-slate-200 dark:border-slate-700">
                            <table className="w-full text-left text-xs">
                                <thead className="sticky top-0 bg-slate-50 text-[11px] font-semibold text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                    <tr>
                                        <th className="px-3 py-2">Row</th>
                                        <th className="px-3 py-2">Result</th>
                                        <th className="px-3 py-2">Entry # / Error</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {commitResult.results.map((res) => (
                                        <tr key={res.row}>
                                            <td className="px-3 py-1.5 font-mono text-slate-500">{res.row}</td>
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
