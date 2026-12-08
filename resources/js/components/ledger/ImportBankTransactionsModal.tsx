import { Link } from '@inertiajs/react';
import {
    AlertCircle,
    AlertTriangle,
    CheckCircle2,
    ChevronDown,
    ChevronRight,
    Download,
    ExternalLink,
    FileSpreadsheet,
    Info,
    Loader2,
    RefreshCw,
    Upload,
} from 'lucide-react';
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

type BankImportRowOutcome = 'created' | 'already_imported' | 'duplicate' | 'conflict' | 'failed';

interface BankImportReferenceDetails {
    code?: string;
    message?: string;
    correction?: string;
    existing_journal_id?: string;
    existing_entry_number?: string;
    existing_status?: string;
    mismatched_fields?: string[];
}

interface BankImportResultMetadata {
    outcome?: BankImportRowOutcome;
    entry_number?: string | null;
    journal_id?: string | null;
    journal_status?: string | null;
    journal_reversed?: boolean;
    mutated?: boolean;
    warnings?: string[];
    duplicate?: BankImportReferenceDetails | null;
    conflict?: BankImportReferenceDetails | null;
    error?: string | null;
}

type BankImportCategorySuggestionStatus = 'suggested' | 'abstained' | 'unavailable';

interface BankImportCategorySuggestion {
    status: BankImportCategorySuggestionStatus;
    reason: string;
    message: string;
    account_id?: string | null;
    account_number?: string | null;
    account_name?: string | null;
    account_type?: string | null;
    confidence?: number | null;
    invocation_id?: string | null;
    model_label?: string | null;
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
    reviewOutcome?: BankImportRowOutcome;
    reviewMessage?: string | null;
    reviewWarnings?: string[];
    categoryId?: string | null;
    aiSuggestion?: BankImportCategorySuggestion | null;
    aiSuggestionApplied?: boolean;
}

interface BankValidateRow extends BankImportResultMetadata {
    row: number;
    valid: boolean;
    normalized_date?: string | null;
    normalized_amount?: string | null;
    errors?: string[];
    category_suggestion?: BankImportCategorySuggestion | null;
}

interface BankValidateResponse {
    rows: BankValidateRow[];
    valid_count: number;
    invalid_count: number;
}

interface BankCommitRowResult extends BankImportResultMetadata {
    row: number;
    success: boolean;
}

interface BankCommitResponse {
    imported: number;
    failed: number;
    total: number;
    created?: number;
    already_imported?: number;
    duplicates?: number;
    conflicts?: number;
    results: BankCommitRowResult[];
}

interface NormalizedCommitRow {
    row: number;
    outcome: BankImportRowOutcome;
    mutated: boolean;
    journalId?: string | null;
    entryNumber?: string | null;
    journalStatus?: string | null;
    journalReversed: boolean;
    warnings: string[];
    message: string;
    summary: string;
    correction?: string | null;
    lifecycleNote?: string | null;
    mismatchedFields: string[];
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

function isBankImportOutcome(value: unknown): value is BankImportRowOutcome {
    return (
        value === 'created' ||
        value === 'already_imported' ||
        value === 'duplicate' ||
        value === 'conflict' ||
        value === 'failed'
    );
}

function lifecycleNote(status: string | null | undefined, reversed: boolean, preExisting: boolean): string | null {
    const normalizedStatus = status?.toLowerCase();
    const subject = preExisting ? 'existing' : 'created';
    if (reversed && normalizedStatus === 'void') {
        return `The ${subject} journal is void and also has a reversal trail.`;
    }
    if (reversed) return `The ${subject} journal has been reversed by a later amendment.`;
    if (normalizedStatus === 'void') return `The ${subject} journal is void.`;
    if (normalizedStatus === 'draft') return `The ${subject} journal is still a draft.`;
    if (normalizedStatus === 'posted') return `The ${subject} journal is posted.`;
    return null;
}

function exactReplayCorrection(status: string | null | undefined, reversed: boolean): string {
    const normalizedStatus = status?.toLowerCase();
    if (reversed) {
        return 'Open the journal to review its reversal or replacement before changing or re-entering the transaction.';
    }
    if (normalizedStatus === 'void') {
        return 'Open the void journal to review its audit trail. If this is intentionally a new transaction, correct it through the journal workflow instead of relying on this replay.';
    }
    if (normalizedStatus === 'draft') {
        return 'Open the existing draft to review, edit, post, or delete it according to your permissions.';
    }
    if (normalizedStatus === 'posted') {
        return 'Open the existing posted journal to review it. Accounting corrections use reversal, amendment, or voiding subject to permissions and period locks.';
    }
    return 'Open the existing journal to review it before correcting the transaction.';
}

function normalizeCommitRow(result: BankCommitRowResult): NormalizedCommitRow {
    const outcome = isBankImportOutcome(result.outcome)
        ? result.outcome
        : result.success
          ? result.mutated === false
              ? 'already_imported'
              : 'created'
          : 'failed';
    const details =
        outcome === 'duplicate'
            ? (result.duplicate ?? null)
            : outcome === 'conflict'
              ? (result.conflict ?? null)
              : (result.duplicate ?? result.conflict ?? null);
    const entryNumber = result.entry_number ?? details?.existing_entry_number ?? null;
    const journalId = result.journal_id ?? details?.existing_journal_id ?? null;
    const journalStatus = result.journal_status ?? details?.existing_status ?? null;
    const journalReversed = result.journal_reversed === true;
    const warnings = Array.isArray(result.warnings) ? result.warnings.filter(Boolean) : [];
    const mutated = typeof result.mutated === 'boolean' ? result.mutated : outcome === 'created' && result.success;
    const note = lifecycleNote(journalStatus, journalReversed, outcome !== 'created');

    let summary: string;
    let message: string;
    let correction = details?.correction ?? null;
    if (outcome === 'created') {
        summary = warnings.length > 0 ? 'Created with warnings' : entryNumber ? `Created ${entryNumber}` : 'Created';
        message = entryNumber ? `Journal created as ${entryNumber}.` : 'Journal created.';
    } else if (outcome === 'already_imported') {
        summary = 'Already imported — unchanged';
        message = `This row is an exact replay of ${entryNumber ?? 'an existing journal'}. No new journal was created.`;
        correction = exactReplayCorrection(journalStatus, journalReversed);
    } else if (outcome === 'duplicate') {
        summary = 'Duplicate — unchanged';
        message =
            details?.message ??
            `Already imported as ${entryNumber ?? 'an existing journal'}. No new journal was created.`;
    } else if (outcome === 'conflict') {
        summary = 'Conflict — not imported';
        message =
            details?.message ?? result.error ?? 'This row conflicts with an existing journal and was not imported.';
    } else {
        summary = 'Not imported';
        message = result.error ?? 'The row could not be imported.';
    }

    return {
        row: result.row,
        outcome,
        mutated,
        journalId,
        entryNumber,
        journalStatus,
        journalReversed,
        warnings,
        message,
        summary,
        correction,
        lifecycleNote: note,
        mismatchedFields: details?.mismatched_fields ?? [],
    };
}

function commitResultHasMutation(result: BankCommitResponse | null): boolean {
    return Boolean(result?.results.some((row) => normalizeCommitRow(row).mutated));
}

function markEditableRowDirty(item: EditableBankRow, patch: Partial<EditableBankRow>): EditableBankRow {
    return {
        ...item,
        ...patch,
        dirty: true,
        selected: false,
        reviewOutcome: undefined,
        reviewMessage: undefined,
        reviewWarnings: undefined,
        categoryId: item.aiSuggestionApplied ? undefined : item.categoryId,
        aiSuggestion: undefined,
        aiSuggestionApplied: false,
    };
}

type BadgeKey = BankImportRowOutcome | 'created_with_warnings';

function ImportOutcomeBadge({
    outcome,
    hasWarnings = false,
}: {
    outcome: BankImportRowOutcome;
    hasWarnings?: boolean;
}) {
    const key: BadgeKey = outcome === 'created' && hasWarnings ? 'created_with_warnings' : outcome;
    const meta = {
        created: {
            label: 'Created',
            className:
                'bg-emerald-50 text-emerald-700 ring-emerald-200 dark:bg-emerald-950/40 dark:text-emerald-300 dark:ring-emerald-900',
            Icon: CheckCircle2,
        },
        created_with_warnings: {
            label: 'Created with warnings',
            className:
                'bg-amber-50 text-amber-800 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-900',
            Icon: AlertTriangle,
        },
        already_imported: {
            label: 'Already imported',
            className: 'bg-sky-50 text-sky-700 ring-sky-200 dark:bg-sky-950/40 dark:text-sky-300 dark:ring-sky-900',
            Icon: Info,
        },
        duplicate: {
            label: 'Duplicate',
            className:
                'bg-amber-50 text-amber-800 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-900',
            Icon: AlertTriangle,
        },
        conflict: {
            label: 'Conflict',
            className:
                'bg-rose-50 text-rose-700 ring-rose-200 dark:bg-rose-950/40 dark:text-rose-300 dark:ring-rose-900',
            Icon: AlertCircle,
        },
        failed: {
            label: 'Failed',
            className:
                'bg-rose-50 text-rose-700 ring-rose-200 dark:bg-rose-950/40 dark:text-rose-300 dark:ring-rose-900',
            Icon: AlertCircle,
        },
    }[key];
    const Icon = meta.Icon;
    return (
        <span
            className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium ring-1 ${meta.className}`}
        >
            <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{meta.label}</span>
        </span>
    );
}

function outcomeRowClass(row: NormalizedCommitRow): string {
    if (row.outcome === 'conflict' || row.outcome === 'failed') return 'bg-rose-50/60 dark:bg-rose-950/20';
    if (row.outcome === 'duplicate' || row.warnings.length > 0) return 'bg-amber-50/60 dark:bg-amber-950/20';
    if (row.outcome === 'already_imported') return 'bg-sky-50/50 dark:bg-sky-950/20';
    return 'bg-white dark:bg-slate-900';
}

function editableReviewRowClass(row: EditableBankRow): string {
    if (!row.valid || row.dirty || row.reviewOutcome === 'conflict' || row.reviewOutcome === 'failed') {
        return 'bg-rose-50/50 dark:bg-rose-950/20';
    }
    if (row.reviewOutcome === 'duplicate' || (row.reviewWarnings?.length ?? 0) > 0) {
        return 'bg-amber-50/60 dark:bg-amber-950/20';
    }
    if (row.reviewOutcome === 'already_imported') return 'bg-sky-50/50 dark:bg-sky-950/20';
    return 'bg-white dark:bg-slate-900';
}

function formatSuggestionConfidence(confidence: number | null | undefined): string | null {
    if (typeof confidence !== 'number' || !Number.isFinite(confidence)) return null;
    return `${Math.round(confidence * 100)}% confidence`;
}

function suggestedAccountLabel(suggestion: BankImportCategorySuggestion): string {
    if (suggestion.account_number && suggestion.account_name) {
        return `${suggestion.account_number} · ${suggestion.account_name}`;
    }
    return suggestion.account_name ?? suggestion.account_number ?? 'Suggested account';
}

function suggestionAttribution(suggestion: BankImportCategorySuggestion): string | null {
    const parts = [
        formatSuggestionConfidence(suggestion.confidence),
        suggestion.model_label ? `Model: ${suggestion.model_label}` : null,
    ].filter(Boolean);
    return parts.length > 0 ? parts.join(' · ') : null;
}

function bankImportRowPayload(row: EditableBankRow) {
    return {
        row: row.row,
        date: row.date,
        amount: row.amount,
        description: row.description,
        ...(row.party ? { party: row.party } : {}),
        ...(row.department ? { department: row.department } : {}),
        ...(row.location ? { location: row.location } : {}),
        ...(row.reference ? { reference: row.reference } : {}),
        ...(row.categoryId ? { category_id: row.categoryId } : {}),
    };
}

function CategorySuggestionCell({
    row,
    defaultCategoryLabel,
    onApply,
    onUseDefault,
}: {
    row: EditableBankRow;
    defaultCategoryLabel: string;
    onApply: (rowNumber: number) => void;
    onUseDefault: (rowNumber: number) => void;
}) {
    const suggestion = row.aiSuggestion ?? null;
    const invocation = suggestion?.invocation_id ? `Invocation ${suggestion.invocation_id.slice(0, 8)}…` : null;

    if (row.dirty) {
        return <span className="text-[11px] text-slate-500 dark:text-slate-400">Re-validation required</span>;
    }

    if (row.aiSuggestionApplied && row.categoryId && suggestion) {
        return (
            <div className="min-w-[180px] space-y-1">
                <div className="flex flex-wrap items-center gap-1">
                    <span className="rounded-full bg-teal-50 px-2 py-0.5 text-[11px] font-medium text-teal-800 ring-1 ring-teal-200 dark:bg-teal-950/40 dark:text-teal-300 dark:ring-teal-900">
                        AI selected
                    </span>
                    <span className="break-words text-[11px] font-medium text-slate-700 dark:text-slate-200">
                        {suggestedAccountLabel(suggestion)}
                    </span>
                </div>
                {suggestionAttribution(suggestion) && (
                    <p className="break-words text-[11px] text-slate-500 dark:text-slate-400">
                        {suggestionAttribution(suggestion)}
                    </p>
                )}
                {invocation && (
                    <p
                        title={suggestion.invocation_id ?? undefined}
                        aria-label={`Invocation ${suggestion.invocation_id}`}
                        className="font-mono text-[10px] text-slate-400 dark:text-slate-500"
                    >
                        {invocation}
                    </p>
                )}
                <button
                    type="button"
                    aria-label={`Use default category for row ${row.row}`}
                    onClick={() => onUseDefault(row.row)}
                    className="min-h-7 cursor-pointer rounded-md px-1 text-[11px] font-medium text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                >
                    Use default instead
                </button>
            </div>
        );
    }

    if (!suggestion) {
        return (
            <div className="min-w-[140px] space-y-0.5">
                <span className="rounded-full bg-slate-100 px-2 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                    Default category
                </span>
                <p className="break-words text-[11px] text-slate-500 dark:text-slate-400">{defaultCategoryLabel}</p>
            </div>
        );
    }

    if (suggestion.status === 'suggested') {
        return (
            <div className="min-w-[190px] space-y-1">
                <div className="flex flex-wrap items-center gap-1">
                    <span className="rounded-full bg-indigo-50 px-2 py-0.5 text-[11px] font-medium text-indigo-700 ring-1 ring-indigo-200 dark:bg-indigo-950/40 dark:text-indigo-300 dark:ring-indigo-900">
                        AI suggestion
                    </span>
                    <span className="break-words text-[11px] font-medium text-slate-700 dark:text-slate-200">
                        {suggestedAccountLabel(suggestion)}
                    </span>
                </div>
                {suggestion.account_type && (
                    <p className="text-[11px] capitalize text-slate-500 dark:text-slate-400">
                        {suggestion.account_type.replaceAll('_', ' ')}
                    </p>
                )}
                {suggestionAttribution(suggestion) && (
                    <p className="break-words text-[11px] text-slate-500 dark:text-slate-400">
                        {suggestionAttribution(suggestion)}
                    </p>
                )}
                {invocation && (
                    <p
                        title={suggestion.invocation_id ?? undefined}
                        aria-label={`Invocation ${suggestion.invocation_id}`}
                        className="font-mono text-[10px] text-slate-400 dark:text-slate-500"
                    >
                        {invocation}
                    </p>
                )}
                <div className="flex flex-wrap items-center gap-1">
                    <button
                        type="button"
                        aria-label={`Apply AI category suggestion for row ${row.row}`}
                        onClick={() => onApply(row.row)}
                        className="min-h-7 cursor-pointer rounded-md bg-indigo-600 px-2 text-[11px] font-medium text-white hover:bg-indigo-500"
                    >
                        Apply suggestion
                    </button>
                </div>
            </div>
        );
    }

    const unavailable = suggestion.status === 'unavailable';
    return (
        <div className="min-w-[170px] space-y-1">
            <span
                className={`rounded-full px-2 py-0.5 text-[11px] font-medium ring-1 ${
                    unavailable
                        ? 'bg-slate-50 text-slate-600 ring-slate-200 dark:bg-slate-900 dark:text-slate-300 dark:ring-slate-700'
                        : 'bg-amber-50 text-amber-800 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-900'
                }`}
            >
                {unavailable ? 'AI unavailable' : 'AI abstained'}
            </span>
            <p className="break-words text-[11px] text-slate-500 dark:text-slate-400">{suggestion.message}</p>
            {suggestionAttribution(suggestion) && (
                <p className="break-words text-[11px] text-slate-500 dark:text-slate-400">
                    {suggestionAttribution(suggestion)}
                </p>
            )}
            <p className="text-[11px] text-slate-500 dark:text-slate-400">Using default: {defaultCategoryLabel}</p>
        </div>
    );
}

function summaryToneClass(tone: 'rose' | 'amber' | 'sky' | 'emerald'): string {
    if (tone === 'rose') {
        return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900 dark:bg-rose-950/40 dark:text-rose-300';
    }
    if (tone === 'amber') {
        return 'border-amber-200 bg-amber-50 text-amber-900 dark:border-amber-900 dark:bg-amber-950/40 dark:text-amber-300';
    }
    if (tone === 'sky') {
        return 'border-sky-200 bg-sky-50 text-sky-800 dark:border-sky-900 dark:bg-sky-950/40 dark:text-sky-300';
    }
    return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-300';
}

function journalLinkLabel(row: NormalizedCommitRow): string {
    const status = row.journalStatus?.toLowerCase();
    if (row.journalReversed) return 'Open reversed entry';
    if (status === 'void') return 'Open voided entry';
    if (status === 'draft') return 'Open existing draft';
    return 'Open existing entry';
}

function CommitResultDetails({ row, slug }: { row: NormalizedCommitRow; slug: string }) {
    const [expanded, setExpanded] = useState(false);
    const detailsId = `bank-import-result-${row.row}-details`;
    const hasExpandableDetails = Boolean(
        row.correction ||
        row.lifecycleNote ||
        row.warnings.length > 0 ||
        row.mismatchedFields.length > 0 ||
        row.message.length > 110,
    );
    const displayText = hasExpandableDetails ? row.summary : row.message;
    const journalHref = row.journalId ? workspacePath(slug, `/transactions/${row.journalId}`) : null;

    return (
        <div className="min-w-0 space-y-1.5">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <span className="break-words text-slate-700 dark:text-slate-300">{displayText}</span>
                {journalHref && (
                    <Link
                        href={journalHref}
                        aria-label={`${journalLinkLabel(row)} for row ${row.row}`}
                        className="inline-flex min-h-7 cursor-pointer items-center gap-1 rounded-md px-1 font-medium text-[var(--color-app-header-teal,#1a6b3c)] hover:underline"
                    >
                        <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                        {journalLinkLabel(row)}
                    </Link>
                )}
                {hasExpandableDetails && (
                    <button
                        type="button"
                        aria-expanded={expanded}
                        aria-controls={detailsId}
                        aria-label={`${expanded ? 'Hide' : 'Show'} details for row ${row.row}`}
                        onClick={() => setExpanded((current) => !current)}
                        className="inline-flex min-h-7 cursor-pointer items-center gap-0.5 rounded-md px-1 font-medium text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                        {expanded ? (
                            <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                        ) : (
                            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                        )}
                        Details
                    </button>
                )}
            </div>
            <div
                id={detailsId}
                hidden={!expanded}
                className="space-y-1.5 rounded-md bg-white/70 p-2 text-[11px] leading-relaxed text-slate-600 ring-1 ring-slate-200 dark:bg-slate-900/60 dark:text-slate-300 dark:ring-slate-700"
            >
                <p className="break-words">{row.message}</p>
                {row.mismatchedFields.length > 0 && (
                    <p>
                        <span className="font-medium">Mismatched fields:</span> {row.mismatchedFields.join(', ')}
                    </p>
                )}
                {row.warnings.length > 0 && (
                    <div>
                        <p className="font-medium">Warnings</p>
                        <ul className="list-disc pl-4">
                            {row.warnings.map((warning, index) => (
                                <li key={`${index}-${warning}`} className="break-words">
                                    {warning}
                                </li>
                            ))}
                        </ul>
                    </div>
                )}
                {row.lifecycleNote && <p>{row.lifecycleNote}</p>}
                {row.correction && <p className="break-words">{row.correction}</p>}
            </div>
        </div>
    );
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

    const defaultCategoryLabel = useMemo(() => {
        const account = activeAccounts.find((a) => a.id === defaultCategoryId);
        if (!account) return 'selected default category';
        return account.account_number ? `${account.account_number} · ${account.name}` : account.name;
    }, [activeAccounts, defaultCategoryId]);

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
        const didImport = commitResultHasMutation(commitResult);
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
                    rows: rowsToValidate.map(bankImportRowPayload),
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
                    const nonCreatingOutcome =
                        v?.outcome === 'already_imported' || v?.outcome === 'duplicate' || v?.outcome === 'conflict';
                    return {
                        ...r,
                        valid,
                        normalized_date: v?.normalized_date ?? null,
                        normalized_amount: v?.normalized_amount ?? null,
                        errors: v?.errors ?? [],
                        selected: valid && !nonCreatingOutcome,
                        dirty: false,
                        reviewOutcome: v?.outcome,
                        reviewMessage: v?.duplicate?.message ?? v?.conflict?.message ?? v?.error ?? null,
                        reviewWarnings: v?.warnings ?? [],
                        aiSuggestion: valid
                            ? (v?.category_suggestion ??
                              (r.aiSuggestionApplied && r.categoryId ? (r.aiSuggestion ?? null) : null))
                            : null,
                        aiSuggestionApplied: Boolean(valid && r.aiSuggestionApplied && r.categoryId),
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

    const applyCategorySuggestion = useCallback((rowNumber: number) => {
        setEditableRows((prev) =>
            prev.map((item) => {
                const suggestion = item.aiSuggestion;
                if (
                    item.row !== rowNumber ||
                    item.dirty ||
                    !item.valid ||
                    suggestion?.status !== 'suggested' ||
                    !suggestion.account_id
                ) {
                    return item;
                }
                return {
                    ...item,
                    categoryId: suggestion.account_id,
                    aiSuggestionApplied: true,
                };
            }),
        );
    }, []);

    const useDefaultCategory = useCallback((rowNumber: number) => {
        setEditableRows((prev) =>
            prev.map((item) =>
                item.row === rowNumber
                    ? {
                          ...item,
                          categoryId: undefined,
                          aiSuggestionApplied: false,
                      }
                    : item,
            ),
        );
    }, []);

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
                rows: selectedRows.map(bankImportRowPayload),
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

    const aiReviewCounts = useMemo(() => {
        let pending = 0;
        let applied = 0;
        let explanatory = 0;
        for (const row of editableRows) {
            if (row.aiSuggestionApplied) applied += 1;
            else if (row.aiSuggestion?.status === 'suggested') pending += 1;
            else if (row.aiSuggestion) explanatory += 1;
        }
        return { pending, applied, explanatory };
    }, [editableRows]);

    const visibleReviewRows = useMemo(() => {
        if (reviewTab === 'valid') return editableRows.filter((r) => r.valid);
        if (reviewTab === 'invalid') return editableRows.filter((r) => !r.valid || r.dirty);
        return editableRows;
    }, [editableRows, reviewTab]);

    const normalizedCommitRows = useMemo(
        () => (commitResult ? commitResult.results.map((row) => normalizeCommitRow(row)) : []),
        [commitResult],
    );

    const completionSummary = useMemo(() => {
        if (!commitResult) return null;
        const counts = {
            created: 0,
            alreadyImported: 0,
            duplicate: 0,
            conflict: 0,
            failed: 0,
            warningRows: 0,
            mutated: 0,
        };
        normalizedCommitRows.forEach((row) => {
            if (row.outcome === 'created') counts.created += 1;
            if (row.outcome === 'already_imported') counts.alreadyImported += 1;
            if (row.outcome === 'duplicate') counts.duplicate += 1;
            if (row.outcome === 'conflict') counts.conflict += 1;
            if (row.outcome === 'failed') counts.failed += 1;
            if (row.warnings.length > 0) counts.warningRows += 1;
            if (row.mutated) counts.mutated += 1;
        });

        const total = commitResult.total || normalizedCommitRows.length;
        const issueCount = counts.conflict + counts.failed;
        const unchangedCount = counts.alreadyImported + counts.duplicate;
        const headline =
            issueCount > 0
                ? 'Import finished with issues'
                : counts.warningRows > 0
                  ? 'Import complete with warnings'
                  : counts.mutated === 0
                    ? 'No new journals were created'
                    : 'Import complete';
        const tone =
            issueCount > 0
                ? counts.mutated > 0 || unchangedCount > 0
                    ? 'amber'
                    : 'rose'
                : counts.warningRows > 0
                  ? 'amber'
                  : counts.mutated === 0
                    ? 'sky'
                    : 'emerald';
        const plural = (count: number, singular: string, pluralText = `${singular}s`) =>
            `${count} ${count === 1 ? singular : pluralText}`;
        const parts = [`${plural(counts.mutated, 'new journal')} created`];
        if (counts.alreadyImported > 0) parts.push(`${plural(counts.alreadyImported, 'exact replay')} unchanged`);
        if (counts.duplicate > 0) parts.push(`${plural(counts.duplicate, 'duplicate')} not imported`);
        if (counts.conflict > 0) parts.push(`${plural(counts.conflict, 'conflict')} not imported`);
        if (counts.failed > 0) parts.push(`${plural(counts.failed, 'failure')} not imported`);
        if (counts.warningRows > 0) parts.push(`${plural(counts.warningRows, 'row')} created with warnings`);
        const description = `${plural(total, 'submitted row')}: ${parts.join('; ')}.`;
        return {
            counts,
            total,
            issueCount,
            unchangedCount,
            headline,
            tone: tone as 'rose' | 'amber' | 'sky' | 'emerald',
            description,
            liveText: `${headline}. ${description}`,
        };
    }, [commitResult, normalizedCommitRows]);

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
                <div role="status" aria-live="polite" className="sr-only">
                    {step === 'complete' && completionSummary ? completionSummary.liveText : ''}
                </div>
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
                            <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500">
                                <span>{selectedValidCount} selected to import</span>
                                {(aiReviewCounts.pending > 0 ||
                                    aiReviewCounts.applied > 0 ||
                                    aiReviewCounts.explanatory > 0) && (
                                    <span>
                                        · {aiReviewCounts.applied} AI-selected · {aiReviewCounts.pending} suggestion
                                        {aiReviewCounts.pending === 1 ? '' : 's'} pending
                                        {aiReviewCounts.explanatory > 0
                                            ? ` · ${aiReviewCounts.explanatory} using default`
                                            : ''}
                                    </span>
                                )}
                            </div>
                        </div>

                        <div className="flex items-start gap-2 rounded-lg border border-indigo-100 bg-indigo-50/60 px-3 py-2 text-[11px] text-indigo-900 dark:border-indigo-900 dark:bg-indigo-950/30 dark:text-indigo-200">
                            <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            <p>
                                AI category suggestions are advisory only. Apply them row by row; unapplied rows keep
                                the default offset category.
                            </p>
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
                                        <th className="px-2 py-2">Category</th>
                                        <th className="px-2 py-2">Status</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {visibleReviewRows.length === 0 && (
                                        <tr>
                                            <td colSpan={7} className="px-4 py-10 text-center">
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
                                        <tr key={r.row} className={editableReviewRowClass(r)}>
                                            <td className="px-2 py-1.5">
                                                <input
                                                    type="checkbox"
                                                    disabled={
                                                        !r.valid ||
                                                        Boolean(r.dirty) ||
                                                        r.reviewOutcome === 'already_imported' ||
                                                        r.reviewOutcome === 'conflict'
                                                    }
                                                    checked={r.selected}
                                                    aria-label={`Select row ${r.row} for import`}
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
                                                                    ? markEditableRowDirty(item, {
                                                                          date: e.target.value,
                                                                      })
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    aria-label={`Row ${r.row} date`}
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
                                                                    ? markEditableRowDirty(item, {
                                                                          amount: e.target.value,
                                                                      })
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    aria-label={`Row ${r.row} amount`}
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
                                                                    ? markEditableRowDirty(item, {
                                                                          description: e.target.value,
                                                                      })
                                                                    : item,
                                                            ),
                                                        )
                                                    }
                                                    aria-label={`Row ${r.row} description`}
                                                    className="h-7 w-full min-w-[160px] rounded border border-slate-200 bg-white px-1.5 text-xs dark:border-slate-700 dark:bg-slate-900"
                                                />
                                            </td>
                                            <td className="px-2 py-1.5 align-top">
                                                <CategorySuggestionCell
                                                    row={r}
                                                    defaultCategoryLabel={defaultCategoryLabel}
                                                    onApply={applyCategorySuggestion}
                                                    onUseDefault={useDefaultCategory}
                                                />
                                            </td>
                                            <td className="px-2 py-1.5">
                                                {r.dirty ? (
                                                    <span className="text-amber-600 dark:text-amber-400">
                                                        Modified — click Re-validate
                                                    </span>
                                                ) : !r.valid ? (
                                                    <span className="break-words text-rose-600 dark:text-rose-400">
                                                        {r.errors.join('; ') || 'Invalid'}
                                                    </span>
                                                ) : r.reviewOutcome ? (
                                                    <div className="min-w-0 space-y-1">
                                                        <ImportOutcomeBadge
                                                            outcome={r.reviewOutcome}
                                                            hasWarnings={(r.reviewWarnings?.length ?? 0) > 0}
                                                        />
                                                        {r.reviewMessage && (
                                                            <div className="break-words text-[11px] text-slate-600 dark:text-slate-300">
                                                                {r.reviewMessage}
                                                            </div>
                                                        )}
                                                    </div>
                                                ) : (
                                                    <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                                                        <CheckCircle2 className="h-3.5 w-3.5" />
                                                        Valid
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

                {step === 'complete' && commitResult && completionSummary && (
                    <div className="space-y-3">
                        <div
                            className={`flex items-start gap-2 rounded-lg border px-3 py-2.5 text-xs ${summaryToneClass(completionSummary.tone)}`}
                        >
                            {completionSummary.tone === 'emerald' ? (
                                <FileSpreadsheet className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                            ) : completionSummary.tone === 'sky' ? (
                                <Info className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                            ) : (
                                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                            )}
                            <div className="min-w-0 space-y-1">
                                <p className="font-semibold">{completionSummary.headline}</p>
                                <p className="break-words">{completionSummary.description}</p>
                                {canPost && postImmediately && completionSummary.unchangedCount > 0 && (
                                    <p className="text-[11px]">
                                        Post-immediately applied only to newly created rows; existing journals were left
                                        unchanged.
                                    </p>
                                )}
                            </div>
                        </div>

                        <div
                            className="flex flex-wrap items-center gap-1.5 text-[11px]"
                            role="list"
                            aria-label="Import outcome counts"
                        >
                            <span
                                role="listitem"
                                className="rounded-full bg-slate-100 px-2 py-0.5 font-medium text-slate-700 dark:bg-slate-800 dark:text-slate-300"
                            >
                                {completionSummary.total} submitted
                            </span>
                            {completionSummary.counts.created > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-emerald-50 px-2 py-0.5 font-medium text-emerald-700 ring-1 ring-emerald-200 dark:bg-emerald-950/40 dark:text-emerald-300 dark:ring-emerald-900"
                                >
                                    {completionSummary.counts.created} created
                                </span>
                            )}
                            {completionSummary.counts.alreadyImported > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-sky-50 px-2 py-0.5 font-medium text-sky-700 ring-1 ring-sky-200 dark:bg-sky-950/40 dark:text-sky-300 dark:ring-sky-900"
                                >
                                    {completionSummary.counts.alreadyImported} already imported
                                </span>
                            )}
                            {completionSummary.counts.duplicate > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-amber-50 px-2 py-0.5 font-medium text-amber-800 ring-1 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-900"
                                >
                                    {completionSummary.counts.duplicate} duplicate
                                    {completionSummary.counts.duplicate !== 1 ? 's' : ''}
                                </span>
                            )}
                            {completionSummary.counts.conflict > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-rose-50 px-2 py-0.5 font-medium text-rose-700 ring-1 ring-rose-200 dark:bg-rose-950/40 dark:text-rose-300 dark:ring-rose-900"
                                >
                                    {completionSummary.counts.conflict} conflict
                                    {completionSummary.counts.conflict !== 1 ? 's' : ''}
                                </span>
                            )}
                            {completionSummary.counts.failed > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-rose-50 px-2 py-0.5 font-medium text-rose-700 ring-1 ring-rose-200 dark:bg-rose-950/40 dark:text-rose-300 dark:ring-rose-900"
                                >
                                    {completionSummary.counts.failed} failed
                                </span>
                            )}
                            {completionSummary.counts.warningRows > 0 && (
                                <span
                                    role="listitem"
                                    className="rounded-full bg-amber-50 px-2 py-0.5 font-medium text-amber-800 ring-1 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-900"
                                >
                                    {completionSummary.counts.warningRows} with warnings
                                </span>
                            )}
                        </div>

                        <div className="max-h-72 overflow-auto rounded-lg border border-slate-200 dark:border-slate-700">
                            <table className="w-full text-left text-xs">
                                <thead className="sticky top-0 bg-slate-50 text-[11px] font-semibold text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                    <tr>
                                        <th className="px-3 py-2">Row</th>
                                        <th className="px-3 py-2">Result</th>
                                        <th className="px-3 py-2">Entry / details</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {normalizedCommitRows.map((row) => (
                                        <tr key={row.row} className={outcomeRowClass(row)}>
                                            <td className="px-3 py-1.5 align-top font-mono text-slate-500">
                                                {row.row}
                                            </td>
                                            <td className="px-3 py-1.5 align-top">
                                                <ImportOutcomeBadge
                                                    outcome={row.outcome}
                                                    hasWarnings={row.warnings.length > 0}
                                                />
                                            </td>
                                            <td className="min-w-0 px-3 py-1.5 align-top break-words text-slate-700 dark:text-slate-300">
                                                <CommitResultDetails row={row} slug={slug} />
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
