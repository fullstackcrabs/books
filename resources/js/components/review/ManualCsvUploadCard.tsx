import { AlertTriangle, FileUp, Loader2, Lock, RefreshCw, UploadCloud } from 'lucide-react';
import { useRef, useState } from 'react';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { ErrorPanel, formatBytes, shortHash, stateLabel } from '@/components/review/ingestionUi';
import { getJsonHeaders } from '@/lib/csrf';
import { workspacePath } from '@/types/books';
import type { FinancialAccountOption, ManualCsvUploadResult, ManualCsvValidationError } from '@/types/books';

const DATE_FORMATS = [
    'AUTO',
    'YYYY-MM-DD',
    'YYYY/MM/DD',
    'MM/DD/YYYY',
    'DD/MM/YYYY',
    'MM-DD-YYYY',
    'DD-MM-YYYY',
    'MMM D, YYYY',
    'MMM DD, YYYY',
] as const;

const MAX_MANUAL_CSV_BYTES = 10 * 1024 * 1024;

interface ManualCsvUploadCardProps {
    slug: string;
    canUpload: boolean;
    financialAccounts: FinancialAccountOption[] | null;
    accountsError: string | null;
    onUploaded: (envelopeId: string) => void;
}

function newIdempotencyKey(): string {
    return `manual-csv-${crypto.randomUUID()}`;
}

async function fileToBase64(file: File): Promise<string> {
    const bytes = new Uint8Array(await file.arrayBuffer());
    let binary = '';
    const chunkSize = 0x8000;
    for (let offset = 0; offset < bytes.length; offset += chunkSize) {
        binary += String.fromCharCode(...bytes.subarray(offset, offset + chunkSize));
    }
    return btoa(binary);
}

async function responseMessage(response: Response): Promise<string> {
    const body = (await response.json().catch(() => null)) as { message?: unknown; code?: unknown } | null;
    if (typeof body?.message === 'string' && body.message.trim()) return body.message;
    if (typeof body?.code === 'string' && body.code.trim()) return body.code;
    if (response.status === 403) return 'You do not have permission to upload manual CSV files in this workspace.';
    return response.statusText || `Upload failed with HTTP ${response.status}`;
}

function validationErrors(upload: ManualCsvUploadResult): ManualCsvValidationError[] {
    return Array.isArray(upload.validation_errors) ? upload.validation_errors : [];
}

export default function ManualCsvUploadCard({
    slug,
    canUpload,
    financialAccounts,
    accountsError,
    onUploaded,
}: ManualCsvUploadCardProps) {
    const inputRef = useRef<HTMLInputElement>(null);
    const uploadInFlightRef = useRef(false);
    const [file, setFile] = useState<File | null>(null);
    const [idempotencyKey, setIdempotencyKey] = useState(newIdempotencyKey);
    const [financialAccountId, setFinancialAccountId] = useState('');
    const [dateFormat, setDateFormat] = useState<(typeof DATE_FORMATS)[number]>('AUTO');
    const [positiveMeaning, setPositiveMeaning] = useState<'inflow' | 'outflow'>('inflow');
    const [uploading, setUploading] = useState(false);
    const [result, setResult] = useState<ManualCsvUploadResult | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [conflict, setConflict] = useState<string | null>(null);

    const resetOutcomeForInputChange = () => {
        setResult(null);
        setError(null);
        setConflict(null);
        setIdempotencyKey(newIdempotencyKey());
    };

    const pickFile = (picked: File | null) => {
        setFile(picked);
        resetOutcomeForInputChange();
    };

    const upload = async () => {
        if (!file || uploading || uploadInFlightRef.current || !canUpload) return;
        if (file.size > MAX_MANUAL_CSV_BYTES) {
            setError('Manual CSV uploads cannot exceed 10 MiB.');
            return;
        }
        uploadInFlightRef.current = true;
        setUploading(true);
        setError(null);
        setConflict(null);
        try {
            const csvContentBase64 = await fileToBase64(file);
            const response = await fetch(workspacePath(slug, '/ingestion/uploads'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: getJsonHeaders(),
                body: JSON.stringify({
                    ingestion_idempotency_key: idempotencyKey,
                    filename: file.name,
                    csv_content_base64: csvContentBase64,
                    financial_account_id: financialAccountId || null,
                    date_format: dateFormat,
                    positive_is_inflow: positiveMeaning === 'inflow',
                }),
            });
            if (!response.ok) {
                const message = await responseMessage(response);
                if (response.status === 409) {
                    setConflict(message);
                } else {
                    setError(message);
                }
                return;
            }
            const body = (await response.json()) as { upload?: ManualCsvUploadResult };
            if (!body.upload) {
                setError('The upload response did not include upload metadata.');
                return;
            }
            setResult(body.upload);
            onUploaded(body.upload.envelope_id);
        } catch {
            setError('The upload could not reach the server. Check your connection and try again.');
        } finally {
            uploadInFlightRef.current = false;
            setUploading(false);
        }
    };

    const errors = result ? validationErrors(result) : [];
    const accountOptions = financialAccounts ?? [];

    return (
        <section
            aria-labelledby="manual-csv-upload-title"
            className="rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900"
        >
            <div className="flex flex-col gap-3 border-b border-slate-200 px-4 py-3 sm:flex-row sm:items-start sm:justify-between dark:border-slate-800">
                <div className="min-w-0">
                    <h2
                        id="manual-csv-upload-title"
                        className="flex items-center gap-2 text-sm font-semibold text-slate-900 dark:text-slate-100"
                    >
                        <FileUp className="h-4 w-4 text-[#2a9d8f]" />
                        Manual CSV upload
                    </h2>
                    <p className="mt-1 text-xs leading-relaxed text-slate-600 dark:text-slate-400">
                        Stage rows for review only. Uploading does not approve, post, journal, or reconcile anything.
                    </p>
                </div>
                {file && (
                    <div className="min-w-0 rounded-lg bg-slate-50 px-2.5 py-2 text-xs text-slate-700 sm:text-right dark:bg-slate-950/70 dark:text-slate-300">
                        <p className="max-w-72 truncate font-semibold" title={file.name}>
                            {file.name}
                        </p>
                        <p className="mt-0.5">{formatBytes(file.size)} · key retained while inputs are unchanged</p>
                    </div>
                )}
            </div>

            {!canUpload ? (
                <div className="px-4 py-4">
                    <div className="flex gap-3 rounded-xl border border-slate-200 bg-slate-50 px-3 py-3 dark:border-slate-800 dark:bg-slate-950/60">
                        <Lock className="mt-0.5 h-4 w-4 shrink-0 text-slate-500" />
                        <div>
                            <p className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                Upload unavailable for your role
                            </p>
                            <p className="mt-1 text-sm text-slate-600 dark:text-slate-400">
                                You can inspect staged rows, but manual CSV upload requires draft-journal permission in
                                this workspace.
                            </p>
                        </div>
                    </div>
                </div>
            ) : (
                <div className="grid gap-3 px-4 py-4 lg:grid-cols-[minmax(0,1.4fr)_minmax(180px,0.7fr)_minmax(180px,0.7fr)_minmax(190px,0.8fr)_auto] lg:items-end">
                    <div className="min-w-0">
                        <label htmlFor="manual-csv-file" className={labelClass}>
                            CSV file
                        </label>
                        <input
                            ref={inputRef}
                            id="manual-csv-file"
                            type="file"
                            accept=".csv,text/csv"
                            className="sr-only"
                            onChange={(event) => {
                                pickFile(event.currentTarget.files?.[0] ?? null);
                                event.currentTarget.value = '';
                            }}
                        />
                        <button
                            type="button"
                            onClick={() => inputRef.current?.click()}
                            className="flex min-h-11 w-full cursor-pointer items-center justify-center gap-2 rounded-md border border-dashed border-slate-300 bg-slate-50 px-3 py-2 text-sm font-semibold text-slate-700 transition-colors hover:border-[#2a9d8f] hover:bg-emerald-50/50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-slate-700 dark:bg-slate-950/50 dark:text-slate-200 dark:hover:border-emerald-700 dark:hover:bg-emerald-950/20"
                        >
                            <UploadCloud className="h-4 w-4" />
                            {file ? 'Choose a different CSV' : 'Choose CSV file'}
                        </button>
                        <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                            Required headers: date, description, and amount or debit/credit. Maximum 10 MiB.
                        </p>
                    </div>

                    <div>
                        <label htmlFor="manual-csv-account" className={labelClass}>
                            Financial account
                        </label>
                        <select
                            id="manual-csv-account"
                            value={financialAccountId}
                            onChange={(event) => {
                                setFinancialAccountId(event.target.value);
                                resetOutcomeForInputChange();
                            }}
                            className={inputClass}
                            disabled={financialAccounts === null}
                        >
                            <option value="">Unassigned</option>
                            {accountOptions.map((account) => (
                                <option key={account.id} value={account.id}>
                                    {account.name}
                                    {account.account_mask ? ` · ${account.account_mask}` : ''}
                                </option>
                            ))}
                        </select>
                        <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                            {financialAccounts === null
                                ? 'Loading financial accounts…'
                                : accountOptions.length === 0
                                  ? 'No financial account is available; rows will remain unassigned.'
                                  : 'Optional for manual staging.'}
                        </p>
                    </div>

                    <div>
                        <label htmlFor="manual-csv-date-format" className={labelClass}>
                            Date format
                        </label>
                        <select
                            id="manual-csv-date-format"
                            value={dateFormat}
                            onChange={(event) => {
                                setDateFormat(event.target.value as (typeof DATE_FORMATS)[number]);
                                resetOutcomeForInputChange();
                            }}
                            className={inputClass}
                        >
                            {DATE_FORMATS.map((format) => (
                                <option key={format} value={format}>
                                    {format === 'AUTO' ? 'Auto-detect' : format}
                                </option>
                            ))}
                        </select>
                    </div>

                    <div>
                        <label htmlFor="manual-csv-sign" className={labelClass}>
                            Signed amount convention
                        </label>
                        <select
                            id="manual-csv-sign"
                            value={positiveMeaning}
                            onChange={(event) => {
                                setPositiveMeaning(event.target.value as 'inflow' | 'outflow');
                                resetOutcomeForInputChange();
                            }}
                            className={inputClass}
                        >
                            <option value="inflow">Positive = money in</option>
                            <option value="outflow">Positive = money out</option>
                        </select>
                    </div>

                    <button
                        type="button"
                        disabled={!file || uploading}
                        onClick={() => void upload()}
                        className="inline-flex min-h-11 cursor-pointer items-center justify-center gap-2 rounded-md bg-[#2a9d8f] px-4 py-2 text-sm font-semibold text-white shadow-sm transition-colors hover:bg-[#23867a] focus:ring-2 focus:ring-[#2a9d8f] focus:ring-offset-2 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 dark:focus:ring-offset-slate-900"
                    >
                        {uploading ? <Loader2 className="h-4 w-4 animate-spin" /> : <FileUp className="h-4 w-4" />}
                        {uploading ? 'Uploading…' : result ? 'Retry upload' : 'Stage CSV'}
                    </button>
                </div>
            )}

            {accountsError && (
                <div className="px-4 pb-4">
                    <ErrorPanel title="Financial accounts unavailable" message={accountsError} />
                </div>
            )}

            {(error || conflict) && (
                <div className="px-4 pb-4">
                    <ErrorPanel
                        title={conflict ? 'Idempotency conflict' : 'Upload failed'}
                        message={conflict ?? error ?? 'Upload failed'}
                    />
                    {conflict && (
                        <p className="mt-2 text-xs text-slate-600 dark:text-slate-400">
                            Choose the CSV again to generate a fresh key, or restore the original upload inputs before
                            retrying.
                        </p>
                    )}
                </div>
            )}

            {result && (
                <div className="border-t border-slate-200 px-4 py-4 dark:border-slate-800" aria-live="polite">
                    <div
                        className={`rounded-xl border px-3 py-3 ${
                            result.ingestion_state === 'quarantined'
                                ? 'border-amber-200 bg-amber-50 dark:border-amber-900/70 dark:bg-amber-950/30'
                                : 'border-emerald-200 bg-emerald-50 dark:border-emerald-900/70 dark:bg-emerald-950/25'
                        }`}
                    >
                        <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                            <div className="min-w-0">
                                <p className="flex items-center gap-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                                    {result.ingestion_state === 'quarantined' ? (
                                        <AlertTriangle className="h-4 w-4 text-amber-700 dark:text-amber-300" />
                                    ) : (
                                        <RefreshCw className="h-4 w-4 text-emerald-700 dark:text-emerald-300" />
                                    )}
                                    {result.ingestion_state === 'quarantined'
                                        ? 'Upload quarantined for validation review'
                                        : `${result.item_count} ${result.item_count === 1 ? 'row' : 'rows'} staged for review`}
                                </p>
                                <p className="mt-1 text-xs text-slate-700 dark:text-slate-300">
                                    State: {stateLabel(result.ingestion_state)} · parser {result.parser_version} ·
                                    normalizer {result.normalization_version}
                                </p>
                                {result.idempotent_replay && (
                                    <p className="mt-1 text-xs font-medium text-sky-800 dark:text-sky-200">
                                        Idempotent replay: this key returned the original accepted upload; no duplicate
                                        upload was created.
                                    </p>
                                )}
                                {result.payload_reuse_envelope_ids.length > 0 && (
                                    <p className="mt-1 text-xs text-amber-800 dark:text-amber-200">
                                        Byte-identical CSV content was previously seen in{' '}
                                        {result.payload_reuse_envelope_ids.length} upload
                                        {result.payload_reuse_envelope_ids.length === 1 ? '' : 's'}
                                        {result.payload_reuse_truncated ? ' (list truncated)' : ''}. Rows remain
                                        reviewable with duplicate metadata.
                                    </p>
                                )}
                                <p className="mt-1 font-mono text-[11px] break-all text-slate-500 dark:text-slate-400">
                                    payload {shortHash(result.payload_sha256, 18)}
                                    {result.normalized_payload_sha256
                                        ? ` · normalized ${shortHash(result.normalized_payload_sha256, 18)}`
                                        : ' · normalized hash unavailable'}
                                </p>
                            </div>
                            <button
                                type="button"
                                onClick={() => onUploaded(result.envelope_id)}
                                className="inline-flex shrink-0 cursor-pointer items-center justify-center rounded-md border border-emerald-300 bg-white px-3 py-2 text-xs font-semibold text-emerald-800 hover:bg-emerald-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-emerald-800 dark:bg-slate-900 dark:text-emerald-200 dark:hover:bg-emerald-950/40"
                            >
                                Show upload in queue
                            </button>
                        </div>

                        {errors.length > 0 && (
                            <div className="mt-3 rounded-lg border border-amber-200 bg-white/80 p-2 dark:border-amber-900/70 dark:bg-slate-950/50">
                                <p className="text-xs font-semibold text-amber-900 dark:text-amber-100">
                                    Validation errors
                                </p>
                                <ul className="mt-2 max-h-44 space-y-1 overflow-y-auto text-xs text-slate-700 dark:text-slate-300">
                                    {errors.map((validationError, index) => (
                                        <li key={`${validationError.code}-${index}`} className="wrap-anywhere">
                                            <span className="font-semibold">
                                                {validationError.row_index !== null
                                                    ? `Row ${validationError.row_index}`
                                                    : 'File'}
                                                {validationError.field ? ` · ${validationError.field}` : ''} ·{' '}
                                                {validationError.code}:
                                            </span>{' '}
                                            {validationError.message}
                                        </li>
                                    ))}
                                </ul>
                            </div>
                        )}
                    </div>
                </div>
            )}
        </section>
    );
}
